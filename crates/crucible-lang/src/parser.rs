//! A recursive-descent parser over the significant tokens.
//!
//! It never stops at the first error: each problem is a diagnostic, a missing
//! name becomes an empty identifier, and parsing resumes at the next entry or
//! declaration, so one run reports every problem in a file.

use crate::ast::{
    Annotation, Arg, Block, Clause, ClauseValue, Constraint, ConstraintValue, Conversion, Decl,
    Doc, Dotted, EnumDecl, ErrorDecl, Except, Field, File, Hook, Ident, Item, Key, ListDecl,
    MapDecl, MetaType, Metadata, NumLit, PermissionEntry, ResourceEntry, Scalar, StrLit, Structure,
    Template, TypeRef, Union, Value,
};
use crate::diagnostic::{Diagnostic, deprecated_public};
use crate::lexer::{Token, TokenKind, unescape};
use crate::span::Span;

mod migrations;
mod operations;
mod permissions;
mod roles;
mod rules;

/// Words that may precede a declaration or an input/output body.
const MODIFIERS: &[&str] = &[
    "readonly",
    "idempotent",
    "anonymous",
    // Deprecated spelling of `anonymous`, accepted with a warning for one
    // minor release.
    "public",
    "strict",
    "internal",
    "sensitive",
    "clearable",
    "sparse",
];

/// Words that may precede a resource's `id` or `property` (decision 34a).
const ENTRY_MODIFIERS: &[&str] = &["readonly", "immutable", "writeonly"];

const SCALARS: &[&str] = &[
    "string",
    "boolean",
    "byte",
    "short",
    "integer",
    "long",
    "float",
    "double",
    "bigInteger",
    "bigDecimal",
    "timestamp",
    "blob",
    "document",
];

const DECLARATIONS: &[&str] = &[
    "service",
    "protocol",
    "resource",
    "operation",
    "channel",
    "template",
    "structure",
    "union",
    "error",
    "enum",
    "list",
    "map",
    "metadata",
    "rule",
    "except",
    "migration",
    "conversion",
    "scope",
    "role",
];

/// Words that end an `is` operand's word list or a rule kind.
const RULE_WORDS: &[&str] = &["where", "must", "every", "no", "and", "or"];

/// How deeply brackets and `not`s may nest. Recursion past this would risk
/// the stack, which is not a panic the editor's server could survive; real
/// models stay far below it.
const MAX_DEPTH: usize = 64;

/// A resource body entry: an identifier or property, or a permission.
enum ResourceItem {
    Entry(ResourceEntry),
    Permission(PermissionEntry),
}

pub(crate) struct Parser<'s> {
    source: &'s str,
    tokens: &'s [Token],
    /// Indices of the significant (non-trivia) tokens.
    sig: Vec<usize>,
    pos: usize,
    /// Current bracket nesting, bounded by [`MAX_DEPTH`].
    depth: usize,
    too_deep_reported: bool,
    /// Doc comments attached to something; any other is reported.
    docs_used: Vec<Span>,
    pub(crate) diagnostics: Vec<Diagnostic>,
}

impl<'s> Parser<'s> {
    pub(crate) fn new(source: &'s str, tokens: &'s [Token]) -> Self {
        // Unknown characters were reported by the lexer; skipping them here
        // keeps the parser from reporting them a second time.
        let sig = tokens
            .iter()
            .enumerate()
            .filter(|(_, token)| !token.kind.is_trivia() && token.kind != TokenKind::Unknown)
            .map(|(index, _)| index)
            .collect();
        Self {
            source,
            tokens,
            sig,
            pos: 0,
            depth: 0,
            too_deep_reported: false,
            docs_used: Vec::new(),
            diagnostics: Vec::new(),
        }
    }

    /// Enters one level of nesting, or reports that the input nests too
    /// deeply (once per file) and refuses.
    fn enter(&mut self) -> bool {
        if self.depth >= MAX_DEPTH {
            if !self.too_deep_reported {
                self.too_deep_reported = true;
                self.error(
                    self.here(),
                    format!("brackets nest more than {MAX_DEPTH} levels deep here"),
                );
            }
            return false;
        }
        self.depth += 1;
        true
    }

    fn leave(&mut self) {
        self.depth -= 1;
    }

    // ---- token access ------------------------------------------------------

    fn token(&self, ahead: usize) -> Option<Token> {
        self.sig
            .get(self.pos + ahead)
            .map(|&index| self.tokens[index])
    }

    fn kind(&self, ahead: usize) -> Option<TokenKind> {
        self.token(ahead).map(|token| token.kind)
    }

    fn text(&self, ahead: usize) -> &'s str {
        self.token(ahead)
            .map_or("", |token| token.span.text(self.source))
    }

    fn at(&self, kind: TokenKind) -> bool {
        self.kind(0) == Some(kind)
    }

    fn at_word(&self, word: &str) -> bool {
        self.at_word_ahead(0, word)
    }

    fn at_word_ahead(&self, ahead: usize, word: &str) -> bool {
        self.kind(ahead) == Some(TokenKind::Ident) && self.text(ahead) == word
    }

    fn at_end(&self) -> bool {
        self.pos >= self.sig.len()
    }

    fn bump(&mut self) -> Option<Token> {
        let token = self.token(0)?;
        self.pos += 1;
        Some(token)
    }

    /// The current token's span, or an empty span at the end of the source.
    fn here(&self) -> Span {
        self.token(0).map_or_else(
            || Span::new(self.source.len(), self.source.len()),
            |token| token.span,
        )
    }

    /// The end of the last consumed token, for closing an item's span.
    fn last_end(&self) -> Span {
        self.pos
            .checked_sub(1)
            .and_then(|index| self.sig.get(index))
            .map_or(Span::default(), |&index| self.tokens[index].span)
    }

    fn found(&self) -> String {
        match self.token(0) {
            None => "the end of the file".to_owned(),
            Some(token) if token.kind == TokenKind::Ident => {
                format!("`{}`", token.span.text(self.source))
            }
            Some(token) => token.kind.describe().to_owned(),
        }
    }

    fn error(&mut self, span: Span, message: impl Into<String>) {
        self.diagnostics.push(Diagnostic::new(span, message));
    }

    fn expected(&mut self, what: &str) {
        let message = format!("expected {what}, found {}", self.found());
        self.error(self.here(), message);
    }

    fn eat(&mut self, kind: TokenKind) -> bool {
        if self.at(kind) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn eat_word(&mut self, word: &str) -> bool {
        if self.at_word(word) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, kind: TokenKind) -> bool {
        if self.eat(kind) {
            true
        } else {
            self.expected(kind.describe());
            false
        }
    }

    fn expect_word(&mut self, word: &str) -> bool {
        if self.eat_word(word) {
            true
        } else {
            self.expected(&format!("`{word}`"));
            false
        }
    }

    fn skip_separators(&mut self) {
        while self.at(TokenKind::Comma) || self.at(TokenKind::Semi) {
            self.pos += 1;
        }
    }

    /// Whether the tokens ahead are a declaration's head, such as
    /// `structure Name {` or `list Names:`, after any annotations and
    /// modifiers. Inside a body that means its `}` is missing. It reads token
    /// shapes only: layout carries no meaning (decision 65), and no member or
    /// entry has these shapes.
    fn declaration_ahead(&self) -> bool {
        let mut i = 0;
        while self.kind(i) == Some(TokenKind::At) {
            i += 1;
            if self.kind(i) == Some(TokenKind::Ident) {
                i += 1;
            }
            if self.kind(i) == Some(TokenKind::LParen) {
                i = self.past_group(i);
            }
        }
        while self.kind(i) == Some(TokenKind::Ident)
            && MODIFIERS.contains(&self.text(i))
            && self.kind(i + 1) == Some(TokenKind::Ident)
        {
            i += 1;
        }
        if self.kind(i) != Some(TokenKind::Ident) {
            return false;
        }
        let named = self.kind(i + 1) == Some(TokenKind::Ident);
        let next = self.kind(i + 2);
        let word_next = |word: &str| self.at_word_ahead(i + 2, word);
        match self.text(i) {
            "service" | "protocol" | "union" | "error" | "template" | "channel" => {
                named && next == Some(TokenKind::LBrace)
            }
            "resource" => named && (next == Some(TokenKind::LBrace) || word_next("in")),
            "operation" | "rule" => {
                named && matches!(next, Some(TokenKind::LBrace | TokenKind::Ident))
            }
            "structure" => named && (next == Some(TokenKind::LBrace) || word_next("for")),
            "enum" => named && matches!(next, Some(TokenKind::LBrace | TokenKind::Colon)),
            "list" | "map" => named && next == Some(TokenKind::Colon),
            "metadata" => named && word_next("on"),
            "except" => named && word_next("for"),
            "conversion" => named && next == Some(TokenKind::Arrow),
            "scope" | "role" => named && next == Some(TokenKind::Eq),
            "migration" => self.kind(i + 1) == Some(TokenKind::String),
            word if SCALARS.contains(&word) => named,
            _ => false,
        }
    }

    /// The index just past the bracketed group that opens at `ahead`.
    fn past_group(&self, ahead: usize) -> usize {
        let mut depth = 0usize;
        let mut i = ahead;
        while let Some(kind) = self.kind(i) {
            i += 1;
            match kind {
                TokenKind::LBrace | TokenKind::LParen | TokenKind::LBracket => depth += 1,
                TokenKind::RBrace | TokenKind::RParen | TokenKind::RBracket => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
        }
        i
    }

    /// Whether a bracketed list should stop here without consuming: at a
    /// closer that is not its own, or at a declaration, so one missing `)`
    /// or `]` cannot swallow the rest of the file.
    fn list_interrupted(&mut self, closer: TokenKind) -> bool {
        let stray = matches!(
            self.kind(0),
            Some(TokenKind::RBrace | TokenKind::RParen | TokenKind::RBracket)
        ) && !self.at(closer);
        if stray || self.declaration_ahead() {
            self.expected(closer.describe());
            return true;
        }
        false
    }

    /// The `///` lines before the current token, which document it. Plain
    /// `//` comments between them do not detach the documentation.
    fn doc(&self) -> Option<Doc> {
        let &current = self.sig.get(self.pos)?;
        let mut lines = Vec::new();
        let mut starts = Vec::new();
        let mut span: Option<Span> = None;
        for token in self.tokens[..current].iter().rev() {
            match token.kind {
                TokenKind::Whitespace | TokenKind::LineComment => {}
                TokenKind::DocComment => {
                    let whole = token.span.text(self.source);
                    let text = whole.strip_prefix("///").unwrap_or(whole);
                    let text = text.strip_prefix(' ').unwrap_or(text);
                    lines.push(text.trim_end_matches('\r'));
                    starts.push(token.span.start + (whole.len() - text.len()) as u32);
                    span = Some(span.map_or(token.span, |s| s.to(token.span)));
                }
                _ => break,
            }
        }
        let span = span?;
        lines.reverse();
        starts.reverse();
        Some(Doc {
            text: lines.join("\n"),
            span,
            line_starts: starts,
        })
    }

    /// The documentation of what is parsed next, recorded as attached.
    fn take_doc(&mut self) -> Option<Doc> {
        let doc = self.doc();
        if let Some(doc) = &doc {
            self.docs_used.push(doc.span);
        }
        doc
    }

    /// Doc comments attached to nothing: documentation that would be lost.
    fn report_orphan_docs(&mut self) {
        let orphans: Vec<Span> = self
            .tokens
            .iter()
            .filter(|token| token.kind == TokenKind::DocComment)
            .map(|token| token.span)
            .filter(|span| {
                !self
                    .docs_used
                    .iter()
                    .any(|used| used.start <= span.start && span.end <= used.end)
            })
            .collect();
        for span in orphans {
            self.diagnostics.push(Diagnostic::warning(
                span,
                "this doc comment documents nothing here; use `//` for a plain comment",
            ));
        }
    }

    // ---- primitives --------------------------------------------------------

    fn ident(&mut self, what: &str) -> Ident {
        if self.at(TokenKind::Ident) {
            let token = self.bump().expect("checked");
            Ident {
                name: token.span.text(self.source).to_owned(),
                span: token.span,
            }
        } else {
            self.expected(what);
            Ident::missing(self.here())
        }
    }

    fn string(&mut self, what: &str) -> StrLit {
        if !self.at(TokenKind::String) {
            self.expected(what);
            return StrLit {
                value: String::new(),
                span: self.here(),
            };
        }
        let token = self.bump().expect("checked");
        let value = match unescape(token.span.text(self.source)) {
            Ok(value) => value,
            Err(message) => {
                self.error(token.span, message);
                String::new()
            }
        };
        StrLit {
            value,
            span: token.span,
        }
    }

    fn number(&mut self, what: &str) -> NumLit {
        if self.at(TokenKind::Number) {
            let token = self.bump().expect("checked");
            NumLit {
                text: token.span.text(self.source).to_owned(),
                span: token.span,
            }
        } else {
            self.expected(what);
            NumLit {
                text: String::new(),
                span: self.here(),
            }
        }
    }

    fn skip_group(&mut self) {
        let mut depth = 0usize;
        while let Some(kind) = self.kind(0) {
            match kind {
                TokenKind::LBrace | TokenKind::LParen | TokenKind::LBracket => depth += 1,
                TokenKind::RBrace | TokenKind::RParen | TokenKind::RBracket => {
                    depth = depth.saturating_sub(1)
                }
                _ => {}
            }
            self.pos += 1;
            if depth == 0 {
                break;
            }
        }
    }

    /// Parses `{ entry* }`. An entry that consumes nothing has reported an
    /// error; the offending token (or bracketed group) is skipped. A
    /// declaration's head ends the body: its `}` is missing.
    fn braced<T>(&mut self, entry: impl FnMut(&mut Self) -> Option<T>) -> Vec<T> {
        self.braced_in(true, entry)
    }

    /// [`Self::braced`], optionally not stopping at declaration heads: an
    /// example's `error Name { ... }` part has one's shape.
    fn braced_in<T>(
        &mut self,
        stop_at_declarations: bool,
        mut entry: impl FnMut(&mut Self) -> Option<T>,
    ) -> Vec<T> {
        let mut out = Vec::new();
        if !self.at(TokenKind::LBrace) {
            self.expected("`{`");
            return out;
        }
        if !self.enter() {
            self.skip_group();
            return out;
        }
        self.pos += 1;
        loop {
            self.skip_separators();
            match self.kind(0) {
                None => {
                    self.expected("`}`");
                    break;
                }
                Some(TokenKind::RBrace) => {
                    self.pos += 1;
                    break;
                }
                _ if stop_at_declarations && self.declaration_ahead() => {
                    self.expected("`}` before the next declaration");
                    break;
                }
                _ => {}
            }
            let start = self.pos;
            if let Some(value) = entry(self) {
                out.push(value);
            }
            if self.pos == start {
                self.skip_group();
            }
        }
        self.leave();
        out
    }

    fn annotations(&mut self) -> Vec<Annotation> {
        let mut out = Vec::new();
        while self.at(TokenKind::At) {
            let start = self.bump().expect("checked").span;
            let name = self.ident("an annotation name");
            let args = if self.at(TokenKind::LParen) {
                self.call_args()
            } else {
                Vec::new()
            };
            out.push(Annotation {
                name,
                args,
                span: start.to(self.last_end()),
            });
        }
        out
    }

    fn call_args(&mut self) -> Vec<Arg> {
        let mut out = Vec::new();
        if !self.at(TokenKind::LParen) {
            self.expected("`(`");
            return out;
        }
        if !self.enter() {
            self.skip_group();
            return out;
        }
        self.pos += 1;
        loop {
            self.skip_separators();
            match self.kind(0) {
                None => {
                    self.expected("`)`");
                    break;
                }
                Some(TokenKind::RParen) => {
                    self.pos += 1;
                    break;
                }
                _ if self.list_interrupted(TokenKind::RParen) => break,
                _ => {}
            }
            let start = self.pos;
            let span_start = self.here();
            let key = if self.at(TokenKind::Ident) && self.kind(1) == Some(TokenKind::Colon) {
                let key = self.ident("a name");
                self.pos += 1;
                Some(Key::Name(key))
            } else if self.at(TokenKind::String) && self.kind(1) == Some(TokenKind::Eq) {
                let key = self.string("a string");
                self.pos += 1;
                Some(Key::Text(key))
            } else {
                None
            };
            if let Some(value) = self.value() {
                out.push(Arg {
                    key,
                    value,
                    span: span_start.to(self.last_end()),
                });
            }
            if self.pos == start {
                self.skip_group();
            }
        }
        self.leave();
        out
    }

    fn value(&mut self) -> Option<Value> {
        match self.kind(0) {
            Some(TokenKind::String) => Some(Value::Str(self.string("a string"))),
            Some(TokenKind::Number) => Some(Value::Number(self.number("a number"))),
            Some(TokenKind::Ident) => Some(Value::Ident(self.ident("a name"))),
            Some(TokenKind::LBracket) => {
                let start = self.here();
                if !self.enter() {
                    self.skip_group();
                    return None;
                }
                self.pos += 1;
                let mut items = Vec::new();
                loop {
                    self.skip_separators();
                    match self.kind(0) {
                        None => {
                            self.expected("`]`");
                            break;
                        }
                        Some(TokenKind::RBracket) => {
                            self.pos += 1;
                            break;
                        }
                        _ if self.list_interrupted(TokenKind::RBracket) => break,
                        _ => {}
                    }
                    let before = self.pos;
                    if let Some(value) = self.value() {
                        items.push(value);
                    }
                    if self.pos == before {
                        self.skip_group();
                    }
                }
                self.leave();
                Some(Value::List(items, start.to(self.last_end())))
            }
            Some(TokenKind::LBrace) => {
                let start = self.here();
                let fields = self.braced(|p| {
                    let field_start = p.here();
                    let key = match p.kind(0) {
                        Some(TokenKind::Ident) => Key::Name(p.ident("a field name")),
                        Some(TokenKind::String) => Key::Text(p.string("a field name")),
                        _ => {
                            p.expected("a field name");
                            return None;
                        }
                    };
                    p.expect(TokenKind::Colon);
                    let value = p.value()?;
                    Some(Field {
                        key,
                        value,
                        span: field_start.to(p.last_end()),
                    })
                });
                Some(Value::Object(fields, start.to(self.last_end())))
            }
            _ => {
                self.expected("a value");
                None
            }
        }
    }

    fn type_ref(&mut self, what: &str) -> TypeRef {
        let name = self.ident(what);
        let constraints = if self.at(TokenKind::LBrace) {
            self.constraints()
        } else {
            Vec::new()
        };
        TypeRef {
            span: name.span.to(self.last_end()),
            name,
            constraints,
        }
    }

    fn constraints(&mut self) -> Vec<Constraint> {
        self.braced(|p| {
            if !p.at(TokenKind::Ident) {
                p.expected("a constraint such as `length`, `range` or `pattern`");
                return None;
            }
            let name = p.ident("a constraint");
            let value = match name.name.as_str() {
                "unique" => ConstraintValue::Flag,
                "length" | "range" => {
                    let min = p.at(TokenKind::Number).then(|| p.number("a number"));
                    p.expect(TokenKind::DotDot);
                    let max = p.at(TokenKind::Number).then(|| p.number("a number"));
                    ConstraintValue::Range { min, max }
                }
                _ => match p.value() {
                    Some(value) => ConstraintValue::Value(value),
                    None => ConstraintValue::Flag,
                },
            };
            Some(Constraint {
                span: name.span.to(p.last_end()),
                name,
                value,
            })
        })
    }

    fn dotted(&mut self, what: &str) -> Dotted {
        let first = self.ident(what);
        let mut span = first.span;
        let mut parts = vec![first];
        while self.at(TokenKind::Dot) && self.kind(1) == Some(TokenKind::Ident) {
            self.pos += 1;
            let part = self.ident("a name");
            span = span.to(part.span);
            parts.push(part);
        }
        Dotted { parts, span }
    }

    fn ident_list(&mut self) -> Vec<Ident> {
        let mut out = Vec::new();
        if !self.expect(TokenKind::LBracket) {
            return out;
        }
        loop {
            self.skip_separators();
            match self.kind(0) {
                None => {
                    self.expected("`]`");
                    break;
                }
                Some(TokenKind::RBracket) => {
                    self.pos += 1;
                    break;
                }
                _ if self.list_interrupted(TokenKind::RBracket) => break,
                Some(TokenKind::Ident) => out.push(self.ident("a name")),
                _ => {
                    self.expected("a name");
                    self.skip_group();
                }
            }
        }
        out
    }

    fn hook(&mut self) -> Hook {
        let start = self.here();
        self.expect_word("by");
        let is_async = self.eat_word("async");
        self.expect_word("hook");
        Hook {
            is_async,
            span: start.to(self.last_end()),
        }
    }

    // ---- file and items ----------------------------------------------------

    pub(crate) fn file(&mut self) -> File {
        let mut items = Vec::new();
        loop {
            self.skip_separators();
            if self.at_end() {
                break;
            }
            let start = self.pos;
            match self.item() {
                Some(item) => {
                    items.push(item);
                    if self.pos == start {
                        self.recover_item();
                    }
                }
                // A failed item reported its problem, possibly after
                // consuming annotations; skip past it so the same token is
                // not reported again.
                None => self.recover_item(),
            }
        }
        self.report_orphan_docs();
        File { items }
    }

    /// Skips to the next token that can start a declaration outside brackets.
    fn recover_item(&mut self) {
        let mut depth = 0usize;
        let mut first = true;
        while let Some(kind) = self.kind(0) {
            if !first && depth == 0 && self.declaration_ahead() {
                break;
            }
            first = false;
            match kind {
                TokenKind::LBrace | TokenKind::LParen | TokenKind::LBracket => depth += 1,
                TokenKind::RBrace | TokenKind::RParen | TokenKind::RBracket => {
                    depth = depth.saturating_sub(1)
                }
                _ => {}
            }
            self.pos += 1;
        }
    }

    fn modifiers(&mut self) -> Vec<Ident> {
        let mut out = Vec::new();
        // Look ahead so a modifier word can still be a member name; `$`
        // starts an elided member that may carry modifiers of its own.
        while self.at(TokenKind::Ident)
            && MODIFIERS.contains(&self.text(0))
            && matches!(self.kind(1), Some(TokenKind::Ident | TokenKind::Dollar))
        {
            out.push(self.ident("a modifier"));
        }
        out
    }

    fn item(&mut self) -> Option<Item> {
        let doc = self.take_doc();
        let start = self.here();
        let annotations = self.annotations();
        let modifiers = self.modifiers();
        if !self.at(TokenKind::Ident) {
            self.expected("a declaration");
            return None;
        }
        let keyword = self.text(0);
        // Warned here, once per word, whether or not a service reaches the
        // operation; lowering reads `public` as `anonymous`.
        if keyword == "operation" {
            for modifier in modifiers.iter().filter(|m| m.name == "public") {
                self.diagnostics
                    .push(deprecated_public(modifier.span, "on an operation"));
            }
        }
        // A declaration keyword with no name after it (`error: string` at the
        // top level) is one problem; skip it rather than parse a hollow shell.
        let named = match keyword {
            "migration" => self.kind(1) == Some(TokenKind::String),
            word if DECLARATIONS.contains(&word) || SCALARS.contains(&word) => {
                self.kind(1) == Some(TokenKind::Ident)
            }
            _ => true,
        };
        if !named {
            self.pos += 1;
            self.expected(&format!("a name after `{keyword}`"));
            return None;
        }
        let decl = match keyword {
            "service" => {
                self.pos += 1;
                Decl::Service(self.block("a service name"))
            }
            "protocol" => {
                self.pos += 1;
                Decl::Protocol(self.block("a protocol name"))
            }
            "resource" => Decl::Resource(self.resource()),
            "operation" => Decl::Operation(self.operation()),
            "channel" => {
                self.pos += 1;
                let name = self.ident("a channel name");
                let entries = self.braced(Self::channel_entry);
                Decl::Channel(crate::ast::Channel { name, entries })
            }
            "template" => {
                self.pos += 1;
                let role = self.ident("a role such as `lists` or `creates`");
                let entries = self.braced(Self::op_entry);
                Decl::Template(Template { role, entries })
            }
            "structure" => {
                self.pos += 1;
                let name = self.ident("a structure name");
                let resource = self.eat_word("for").then(|| self.ident("a resource name"));
                let mut also = Vec::new();
                if resource.is_some() {
                    while self.eat(TokenKind::Comma) {
                        also.push(self.ident("a resource name"));
                    }
                }
                let members = self.braced(Self::typed_member);
                Decl::Structure(Structure {
                    name,
                    resource,
                    also,
                    members,
                })
            }
            "union" => {
                self.pos += 1;
                let name = self.ident("a union name");
                let members = self.braced(Self::member);
                Decl::Union(Union { name, members })
            }
            "error" => {
                self.pos += 1;
                let name = self.ident("an error name");
                let entries = self.braced(Self::error_entry);
                Decl::Error(ErrorDecl { name, entries })
            }
            "enum" => {
                self.pos += 1;
                let name = self.ident("an enum name");
                let base = self.eat(TokenKind::Colon).then(|| self.ident("`integer`"));
                let values = self.braced(Self::enum_value);
                Decl::Enum(EnumDecl { name, base, values })
            }
            "list" => {
                self.pos += 1;
                let name = self.ident("a list name");
                self.expect(TokenKind::Colon);
                let member = self.ident("the member type");
                let constraints = self.optional_constraints();
                Decl::List(ListDecl {
                    name,
                    member,
                    constraints,
                })
            }
            "map" => {
                self.pos += 1;
                let name = self.ident("a map name");
                self.expect(TokenKind::Colon);
                let key = self.ident("the key type");
                self.expect(TokenKind::Arrow);
                let value = self.ident("the value type");
                let constraints = self.optional_constraints();
                Decl::Map(MapDecl {
                    name,
                    key,
                    value,
                    constraints,
                })
            }
            "metadata" => Decl::Metadata(self.metadata()),
            "rule" => Decl::Rule(self.rule()),
            "except" => {
                self.pos += 1;
                let rule = self.ident("a rule name");
                self.expect_word("for");
                let target = self.ident("the excepted shape or operation");
                self.expect_word("because");
                let reason = self.string("the reason, as a string");
                Decl::Except(Except {
                    rule,
                    target,
                    reason,
                })
            }
            "migration" => Decl::Migration(self.migration()),
            "scope" => Decl::Scope(self.scope_decl()),
            "role" => Decl::Role(self.role_decl()),
            "conversion" => {
                self.pos += 1;
                let from = self.ident("the old type");
                self.expect(TokenKind::Arrow);
                let to = self.ident("the new type");
                let hook = self.hook();
                Decl::Conversion(Conversion { from, to, hook })
            }
            word if SCALARS.contains(&word) => {
                let kind = self.ident("a scalar kind");
                let name = self.ident("a shape name");
                let constraints = self.optional_constraints();
                Decl::Scalar(Scalar {
                    kind,
                    name,
                    constraints,
                })
            }
            _ => {
                self.expected("a declaration such as `structure`, `operation` or `service`");
                return None;
            }
        };
        Some(Item {
            doc,
            annotations,
            modifiers,
            decl,
            span: start.to(self.last_end()),
        })
    }

    fn optional_constraints(&mut self) -> Vec<Constraint> {
        if self.at(TokenKind::LBrace) {
            self.constraints()
        } else {
            Vec::new()
        }
    }

    // ---- service and protocol ----------------------------------------------

    fn block(&mut self, what: &str) -> Block {
        let name = self.ident(what);
        let clauses = self.braced(Self::clause);
        Block { name, clauses }
    }

    fn clause(&mut self) -> Option<Clause> {
        let doc = self.take_doc();
        if !self.at(TokenKind::Ident) {
            self.expected("a clause such as `version` or `operations`");
            return None;
        }
        let name = self.ident("a clause name");
        let value = match self.kind(0) {
            Some(TokenKind::LParen) => ClauseValue::Args(self.call_args()),
            // `{ name: value }` is an object; `{ name value }` nests clauses.
            Some(TokenKind::LBrace)
                if !(self.kind(1) == Some(TokenKind::Ident)
                    && self.kind(2) == Some(TokenKind::Colon)) =>
            {
                ClauseValue::Block(self.braced(Self::clause))
            }
            _ => ClauseValue::Value(self.value()?),
        };
        // `roles [..] custom`: words that qualify the list (docs/roles.md
        // §4.7). No clause is named either, so reading them here takes
        // nothing from the next clause.
        let mut flags = Vec::new();
        while name.name == "roles" && (self.at_word("custom") || self.at_word("direct")) {
            flags.push(self.ident("`custom` or `direct`"));
        }
        Some(Clause {
            doc,
            span: name.span.to(self.last_end()),
            name,
            value,
            flags,
        })
    }

    // ---- metadata ----------------------------------------------------------

    fn metadata(&mut self) -> Metadata {
        self.pos += 1;
        let name = self.ident("a metadata key");
        self.expect_word("on");
        let mut targets = Vec::new();
        loop {
            // A declaration here means the targets are missing; leave it.
            // Target words are also declaration keywords, so only an
            // unambiguous head counts: `structure X {`, not `operation` then
            // the next line's `metadata k`. `enum value` is a target, not an
            // enum named `value`.
            let enum_value = self.at_word("enum") && self.at_word_ahead(1, "value");
            if !enum_value && self.declaration_ahead() && self.kind(2) != Some(TokenKind::Ident) {
                self.expected("a target such as `operation` or `member`");
                break;
            }
            let first = self.ident("a target such as `operation` or `member`");
            let mut target = vec![first];
            if target[0].name == "enum" && self.at_word("value") {
                target.push(self.ident("`value`"));
            }
            targets.push(target);
            if !self.eat(TokenKind::Comma) {
                break;
            }
        }
        let ty = if self.eat(TokenKind::Colon) {
            if self.at_word("enum") && self.kind(1) == Some(TokenKind::LBrace) {
                self.pos += 1;
                Some(MetaType::Enum(self.braced(Self::enum_value)))
            } else {
                Some(MetaType::Type(self.type_ref("a value type")))
            }
        } else {
            None
        };
        let mut conflicts = Vec::new();
        if self.eat_word("conflicts") {
            loop {
                conflicts.push(self.ident("a metadata key"));
                if !self.eat(TokenKind::Comma) {
                    break;
                }
            }
        }
        let retention = self
            .eat_word("retention")
            .then(|| self.ident("`source` or `runtime`"));
        Metadata {
            name,
            targets,
            ty,
            conflicts,
            retention,
        }
    }
}
