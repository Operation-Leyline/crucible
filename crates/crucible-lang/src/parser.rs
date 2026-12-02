//! A recursive-descent parser over the significant tokens.
//!
//! It never stops at the first error: each problem is a diagnostic, a missing
//! name becomes an empty identifier, and parsing resumes at the next entry or
//! declaration, so one run reports every problem in a file.

use crate::ast::{
    Annotation, Arg, AssignedRoles, Assignment, AssignmentKind, Attachment, BindingArg,
    BindingValue, Block, Body, BodyKind, Call, Clause, ClauseValue, Condition, ConditionKind,
    Constraint, ConstraintValue, Conversion, Decl, Doc, Dotted, EnumDecl, EnumValue, ErrorDecl,
    ErrorEntry, Example, ExamplePart, Except, Expr, ExprKind, Field, File, GrantList, Hook, Http,
    Ident, Item, Key, ListDecl, MapDecl, Member, MemberKind, MetaType, Metadata, Migration, NumLit,
    OpEntry, Operand, Operation, Operator, Path, PermissionEntry, Quantifier, Ref, RequireHow,
    Requirement, RequirementKind, Resource, ResourceEntry, ResourceEntryKind, RoleDecl, RoleEntry,
    RoleEntryKind, RoleGrant, Rule, RuleClause, Scalar, ScopeDecl, ScopeTarget, Step, StepKind,
    StrLit, Structure, Target, Template, TypeRef, Union, Value,
};
use crate::diagnostic::{Diagnostic, deprecated_public};
use crate::lexer::{Token, TokenKind, unescape};
use crate::span::Span;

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

    // ---- roles and scopes (docs/roles.md §4) --------------------------------

    /// `scope name = "value" on R | R(*) | service`, at `scope`.
    fn scope_decl(&mut self) -> ScopeDecl {
        self.pos += 1;
        let name = self.ident("a scope name");
        self.expect(TokenKind::Eq);
        let value = self.string("the scope's value in quotes, such as \"organization\"");
        self.expect_word("on");
        let target = if self.at_word("service") {
            ScopeTarget::Service(self.bump().expect("checked").span)
        } else {
            let name = self.ident("a resource, `Resource(*)` or `service`");
            let every = if self.at(TokenKind::LParen) && self.kind(1) == Some(TokenKind::Star) {
                self.pos += 2;
                self.expect(TokenKind::RParen);
                true
            } else {
                false
            };
            ScopeTarget::Resource { name, every }
        };
        ScopeDecl {
            name,
            value,
            target,
        }
    }

    /// `role name = "value" { entries }`, at `role`.
    fn role_decl(&mut self) -> RoleDecl {
        self.pos += 1;
        let name = self.ident("a role name");
        self.expect(TokenKind::Eq);
        let value = self.string("the role's value in quotes, such as \"graphReader\"");
        let entries = self.braced(Self::role_entry);
        RoleDecl {
            name,
            value,
            entries,
        }
    }

    fn role_entry(&mut self) -> Option<RoleEntry> {
        let start = self.here();
        if !self.at(TokenKind::Ident) {
            self.expected("`at`, `includes`, `grants`, `holders` or `assignedBy`");
            return None;
        }
        // Only a grant keeps its documentation; any other entry's `///`
        // is reported as documenting nothing.
        let doc = if self.at_word("grants") {
            self.take_doc()
        } else {
            None
        };
        let keyword = self.ident("a role entry");
        let kind = match keyword.name.as_str() {
            "at" => RoleEntryKind::At(self.ident_list()),
            "includes" => RoleEntryKind::Includes(self.ident_list()),
            "holders" => RoleEntryKind::Holders(self.ident_list()),
            // `assignedBy holders`, Kubernetes' "grant only what you hold"
            // (docs/roles.md §4.5), is not built: say so rather than
            // expecting a `[`.
            "assignedBy" if self.at_word("holders") => {
                let word = self.bump().expect("checked").span;
                self.error(
                    word,
                    "`assignedBy holders` (an assigner may grant only what it holds) is not supported yet; list the roles that may assign it: `assignedBy [role, ..]`",
                );
                return None;
            }
            "assignedBy" => RoleEntryKind::AssignedBy(self.ident_list()),
            "grants" => {
                let resource = self.ident("the resource whose permissions are granted");
                let permissions = self.grant_list();
                let by_service = if self.at_word("by") {
                    let by = self.bump().expect("checked").span;
                    self.expect_word("service");
                    Some(by.to(self.last_end()))
                } else {
                    None
                };
                RoleEntryKind::Grants(RoleGrant {
                    doc,
                    resource,
                    permissions,
                    by_service,
                })
            }
            _ => {
                self.error(
                    keyword.span,
                    format!(
                        "expected `at`, `includes`, `grants`, `holders` or `assignedBy`, found `{}`",
                        keyword.name
                    ),
                );
                return None;
            }
        };
        Some(RoleEntry {
            kind,
            keyword,
            span: start.to(self.last_end()),
        })
    }

    /// `[p, q]`, `[*]` or `[* except [p, q]]`.
    fn grant_list(&mut self) -> GrantList {
        if self.at(TokenKind::LBracket) && self.kind(1) == Some(TokenKind::Star) {
            self.pos += 1;
            let star = self.bump().expect("checked").span;
            let except = if self.eat_word("except") {
                self.ident_list()
            } else {
                Vec::new()
            };
            self.expect(TokenKind::RBracket);
            GrantList::All { star, except }
        } else {
            GrantList::Named(self.ident_list())
        }
    }

    // ---- resources and operations -------------------------------------------

    fn resource(&mut self) -> Resource {
        self.pos += 1;
        let name = self.ident("a resource name");
        let parent = self
            .eat_word("in")
            .then(|| self.ident("the parent resource"));
        let items = self.braced(|p| {
            let doc = p.take_doc();
            let start = p.here();
            let annotations = p.annotations();
            if p.at_word("permission")
                || (p.at_word("internal") && p.at_word_ahead(1, "permission"))
            {
                return Some(ResourceItem::Permission(p.permission_entry(
                    doc,
                    start,
                    annotations,
                )));
            }
            let mut modifiers = Vec::new();
            while p.at(TokenKind::Ident)
                && ENTRY_MODIFIERS.contains(&p.text(0))
                && p.kind(1) == Some(TokenKind::Ident)
            {
                modifiers.push(p.ident("a modifier"));
            }
            let kind = if p.eat_word("id") {
                ResourceEntryKind::Id
            } else if p.eat_word("property") {
                ResourceEntryKind::Property
            } else {
                p.expected("`id` or `property`");
                return None;
            };
            let name = p.ident("a name");
            let optional = p.eat(TokenKind::Question);
            p.expect(TokenKind::Colon);
            let ty = p.type_ref("a type");
            let alias = p.eat_word("as").then(|| p.ident("a member name"));
            Some(ResourceItem::Entry(ResourceEntry {
                doc,
                annotations,
                modifiers,
                kind,
                name,
                optional,
                ty,
                alias,
                span: start.to(p.last_end()),
            }))
        });
        let mut entries = Vec::new();
        let mut permissions = Vec::new();
        for item in items {
            match item {
                ResourceItem::Entry(entry) => entries.push(entry),
                ResourceItem::Permission(permission) => permissions.push(permission),
            }
        }
        Resource {
            name,
            parent,
            entries,
            permissions,
        }
    }

    /// `[internal] permission symbol = "value"`, after its documentation and
    /// annotations.
    fn permission_entry(
        &mut self,
        doc: Option<Doc>,
        start: Span,
        annotations: Vec<Annotation>,
    ) -> PermissionEntry {
        let mut modifiers = Vec::new();
        if self.at_word("internal") {
            modifiers.push(self.ident("`internal`"));
        }
        self.expect_word("permission");
        let name = self.ident("the permission's symbol, such as `mailSend`");
        self.expect(TokenKind::Eq);
        let value = self.string("the permission's value in quotes, such as \"mail:send\"");
        PermissionEntry {
            doc,
            annotations,
            modifiers,
            name,
            value,
            span: start.to(self.last_end()),
        }
    }

    /// `requires ..` or `filters ..`, at its keyword.
    fn requirement(&mut self, doc: Option<Doc>, start: Span) -> Requirement {
        let kind = if self.eat_word("filters") {
            let permission = self.ident("a permission symbol");
            self.expect_word("on");
            let resource = self.ident("the listed resource");
            RequirementKind::Filters {
                permission,
                resource,
            }
        } else {
            self.expect_word("requires");
            // `none` and `pending` are the clauses' own words, never a
            // permission's symbol (lowering refuses one so named).
            if self.at_word("none") {
                let span = self.bump().expect("checked").span;
                if self.at_word("on") || self.at_word("when") || self.at_word("by") {
                    let start = self.here();
                    let word = self.text(0).to_owned();
                    // Read the rest as a clause would, so recovery resumes
                    // after it.
                    self.pos += 1;
                    match word.as_str() {
                        "on" => {
                            self.target();
                        }
                        "when" => {
                            self.condition();
                        }
                        _ => {
                            self.eat_word("handler");
                        }
                    }
                    self.error(
                        start.to(self.last_end()),
                        "`requires none` stands alone: it says the operation needs no permission, on any resource",
                    );
                }
                RequirementKind::None(span)
            } else if self.eat_word("pending") {
                self.expect_word("because");
                RequirementKind::Pending(self.string("the reason, as a string"))
            } else {
                let permission =
                    self.ident("a permission symbol, `none` or `pending because \"..\"`");
                let target = self.eat_word("on").then(|| self.target());
                let mut when = None;
                let mut handler = None;
                loop {
                    if self.at_word("when") && when.is_none() {
                        self.pos += 1;
                        when = Some(self.condition());
                    } else if self.at_word("by") && handler.is_none() {
                        let start = self.here();
                        self.pos += 1;
                        self.expect_word("handler");
                        handler = Some(start.to(self.last_end()));
                    } else {
                        break;
                    }
                }
                RequirementKind::Requires {
                    permission,
                    target,
                    when,
                    handler,
                }
            }
        };
        Requirement {
            doc,
            kind,
            span: start.to(self.last_end()),
        }
    }

    /// `assigns ..`, at its keyword (docs/roles.md §4.5). `none` followed
    /// by `because` and `loaded` are the clause's own words; any other
    /// first word is the member path holding the roles.
    fn assignment(&mut self, doc: Option<Doc>, start: Span) -> Assignment {
        self.expect_word("assigns");
        let kind = if self.at_word("none") && self.text(1) == "because" {
            let none = self.bump().expect("checked").span;
            self.expect_word("because");
            AssignmentKind::None {
                none,
                reason: self.string("the reason, as a string"),
            }
        } else {
            let roles = if self.at_word("loaded") && self.text(1) == "at" {
                AssignedRoles::Loaded(self.bump().expect("checked").span)
            } else {
                AssignedRoles::Member(self.dotted(
                    "the input member holding the roles, `loaded`, or `none because \"..\"`",
                ))
            };
            self.expect_word("at");
            AssignmentKind::Roles {
                roles,
                at: self.target(),
            }
        };
        Assignment {
            doc,
            kind,
            span: start.to(self.last_end()),
        }
    }

    fn target(&mut self) -> Target {
        let resource = self.ident("a resource name");
        let start = resource.span;
        let bindings = if self.at(TokenKind::LParen) {
            let mut out = Vec::new();
            if self.enter() {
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
                    let before = self.pos;
                    if let Some(binding) = self.binding() {
                        out.push(binding);
                    }
                    if self.pos == before {
                        self.skip_group();
                    }
                }
                self.leave();
            } else {
                self.skip_group();
            }
            Some(out)
        } else {
            None
        };
        Target {
            resource,
            bindings,
            span: start.to(self.last_end()),
        }
    }

    fn binding(&mut self) -> Option<BindingArg> {
        let start = self.here();
        let name =
            (self.at(TokenKind::Ident) && self.kind(1) == Some(TokenKind::Colon)).then(|| {
                let name = self.ident("an identifier");
                self.pos += 1;
                name
            });
        let value = if self.at(TokenKind::Star) {
            BindingValue::All(self.bump().expect("checked").span)
        } else if self.eat(TokenKind::Dollar) {
            BindingValue::Label(self.ident("the identifier the input binds"))
        } else if self.at(TokenKind::Ident) {
            BindingValue::Path(self.dotted("an input member path"))
        } else {
            self.expected("`*`, `$identifier` or an input member path");
            return None;
        };
        Some(BindingArg {
            name,
            value,
            span: start.to(self.last_end()),
        })
    }

    /// A `when` condition: `has`, `==` and `in` over member paths, with
    /// `and`, `or`, `not` and parentheses.
    fn condition(&mut self) -> Condition {
        let start = self.here();
        let mut parts = vec![self.condition_and()];
        while self.eat_word("or") {
            parts.push(self.condition_and());
        }
        Self::joined(parts, start.to(self.last_end()), ConditionKind::Or)
    }

    fn condition_and(&mut self) -> Condition {
        let start = self.here();
        let mut parts = vec![self.condition_not()];
        while self.eat_word("and") {
            parts.push(self.condition_not());
        }
        Self::joined(parts, start.to(self.last_end()), ConditionKind::And)
    }

    fn joined(
        mut parts: Vec<Condition>,
        span: Span,
        join: fn(Vec<Condition>) -> ConditionKind,
    ) -> Condition {
        if parts.len() == 1 {
            parts.pop().expect("one")
        } else {
            Condition {
                kind: join(parts),
                span,
            }
        }
    }

    /// Whether `word` (`has`, `not`) is the condition's keyword here
    /// rather than the first segment of a member path: a member named `has`
    /// is followed by `.`, `==` or `in [`, the keyword by what it applies to.
    fn condition_keyword(&self, word: &str) -> bool {
        self.at_word(word)
            && !matches!(self.kind(1), Some(TokenKind::Dot | TokenKind::EqEq))
            && !(self.at_word_ahead(1, "in") && self.kind(2) == Some(TokenKind::LBracket))
    }

    fn condition_not(&mut self) -> Condition {
        let mut starts = Vec::new();
        while self.condition_keyword("not") {
            if starts.len() == MAX_DEPTH {
                self.error(
                    self.here(),
                    format!("more than {MAX_DEPTH} `not`s in a row"),
                );
                while self.eat_word("not") {}
                break;
            }
            starts.push(self.here());
            self.pos += 1;
        }
        let mut condition = self.condition_atom();
        while let Some(start) = starts.pop() {
            let span = start.to(condition.span);
            condition = Condition {
                kind: ConditionKind::Not(Box::new(condition)),
                span,
            };
        }
        condition
    }

    fn condition_atom(&mut self) -> Condition {
        let start = self.here();
        if self.at(TokenKind::LParen) {
            if !self.enter() {
                self.skip_group();
                return Condition {
                    kind: ConditionKind::And(Vec::new()),
                    span: start.to(self.last_end()),
                };
            }
            self.pos += 1;
            let inner = self.condition();
            self.expect(TokenKind::RParen);
            self.leave();
            return Condition {
                kind: inner.kind,
                span: start.to(self.last_end()),
            };
        }
        if self.condition_keyword("has") {
            self.pos += 1;
            let path = self.dotted("the member that must be present");
            return Condition {
                kind: ConditionKind::Has(path),
                span: start.to(self.last_end()),
            };
        }
        let path = self.dotted("a condition: `has`, `==` or `in` over input members");
        let kind = if self.eat(TokenKind::EqEq) {
            match self.value() {
                Some(value) => ConditionKind::Equals(path, value),
                None => ConditionKind::Has(path),
            }
        } else if self.eat_word("in") {
            match self.value() {
                Some(value) => ConditionKind::In(path, value),
                None => ConditionKind::Has(path),
            }
        } else {
            self.expected("`==` or `in` after the member path, or `has` before it");
            ConditionKind::Has(path)
        };
        Condition {
            kind,
            span: start.to(self.last_end()),
        }
    }

    fn operation(&mut self) -> Operation {
        self.pos += 1;
        let name = self.ident("an operation name");
        // Any word here is a role, so a misspelt one (`reeds`) is reported by
        // lowering as an unknown role rather than as a missing `{`.
        let attachment = if self.at(TokenKind::Ident) {
            let start = self.here();
            let role = self.ident("a role");
            let resource = self.ident("a resource name");
            let collection = self.eat_word("collection");
            Some(Attachment {
                role,
                resource,
                collection,
                span: start.to(self.last_end()),
            })
        } else {
            None
        };
        let entries = self.braced(Self::op_entry);
        Operation {
            name,
            attachment,
            entries,
        }
    }

    fn channel_entry(&mut self) -> Option<crate::ast::ChannelEntry> {
        use crate::ast::ChannelEntry;

        let start = self.here();
        if self.eat_word("path") {
            return Some(ChannelEntry::Path(self.string("a channel path in quotes")));
        }
        if self.at_word("client") || self.at_word("server") {
            let client = self.eat_word("client");
            if !client {
                self.expect_word("server");
            }
            self.expect_word("message");
            let name = self.ident("a message union name");
            return Some(if client {
                ChannelEntry::ClientMessage(name)
            } else {
                ChannelEntry::ServerMessage(name)
            });
        }
        if self.at_word("requires") {
            let doc = self.take_doc();
            return Some(ChannelEntry::Requirement(Box::new(
                self.requirement(doc, start),
            )));
        }
        self.expected("`path`, `client message`, `server message` or `requires`");
        None
    }

    fn op_entry(&mut self) -> Option<OpEntry> {
        // Only examples and bodies keep documentation; a doc comment on any
        // other entry is reported as documenting nothing.
        let doc = self.doc();
        let start = self.here();
        if self.at_word("http") && self.kind(1) == Some(TokenKind::Ident) {
            self.pos += 1;
            let method = self.ident("an HTTP method");
            let uri = self.string("a URI pattern in quotes");
            let status = self
                .eat(TokenKind::Arrow)
                .then(|| self.number("a status code"));
            return Some(OpEntry::Http(Http {
                method,
                uri,
                status,
                span: start.to(self.last_end()),
            }));
        }
        if self.at_word("errors") && self.kind(1) == Some(TokenKind::LBracket) {
            self.pos += 1;
            let errors = self.ident_list();
            return Some(OpEntry::Errors(errors, start.to(self.last_end())));
        }
        if self.at_word("example") && self.kind(1) == Some(TokenKind::String) {
            let doc = self.take_doc();
            self.pos += 1;
            let title = self.string("a title");
            let parts = self.braced_in(false, |p| {
                if p.eat_word("input") {
                    p.value().map(ExamplePart::Input)
                } else if p.eat_word("output") {
                    p.value().map(ExamplePart::Output)
                } else if p.eat_word("error") {
                    let name = p.ident("an error name");
                    p.value().map(|value| ExamplePart::Error(name, value))
                } else {
                    p.expected("`input`, `output` or `error`");
                    None
                }
            });
            return Some(OpEntry::Example(Example {
                doc,
                title,
                parts,
                span: start.to(self.last_end()),
            }));
        }
        if (self.at_word("requires") || self.at_word("filters"))
            && self.kind(1) == Some(TokenKind::Ident)
        {
            let doc = self.take_doc();
            return Some(OpEntry::Requirement(self.requirement(doc, start)));
        }
        if self.at_word("assigns") && self.kind(1) == Some(TokenKind::Ident) {
            let doc = self.take_doc();
            return Some(OpEntry::Assigns(self.assignment(doc, start)));
        }
        if self.at(TokenKind::Ident) && self.kind(1) == Some(TokenKind::LParen) {
            let name = self.ident("a name");
            let args = self.call_args();
            return Some(OpEntry::Call(Call {
                name,
                args,
                span: start.to(self.last_end()),
            }));
        }
        let modifiers = self.modifiers();
        let kind = if self.eat_word("input") {
            BodyKind::Input
        } else if self.eat_word("output") {
            BodyKind::Output
        } else {
            self.expected(
                "`http`, `input`, `output`, `errors`, `example`, `requires`, `filters`, `assigns` or a clause",
            );
            return None;
        };
        if let Some(doc) = &doc {
            self.docs_used.push(doc.span);
        }
        let stream = if self.eat_word("stream") {
            Some(self.ident("a stream item type"))
        } else {
            None
        };
        let members = if stream.is_some() {
            Vec::new()
        } else {
            self.braced(Self::typed_member)
        };
        Some(OpEntry::Body(Body {
            doc,
            modifiers,
            kind,
            stream,
            members,
            span: start.to(self.last_end()),
        }))
    }

    // ---- members -----------------------------------------------------------

    /// A member of a structure, an operation body or an error, which needs a
    /// type: `name string` is reported as a missing `:`.
    fn typed_member(&mut self) -> Option<Member> {
        self.member_in(true)
    }

    /// A union arm, which may have no type.
    fn member(&mut self) -> Option<Member> {
        self.member_in(false)
    }

    fn member_in(&mut self, typed: bool) -> Option<Member> {
        let doc = self.take_doc();
        let start = self.here();
        let annotations = self.annotations();
        let modifiers = self.modifiers();
        let kind = if self.at_word("include") && self.kind(1) == Some(TokenKind::Ident) {
            self.pos += 1;
            MemberKind::Include(self.ident("a structure name"))
        } else if self.at(TokenKind::Dollar) && self.kind(1) == Some(TokenKind::Star) {
            let start = self.bump().expect("checked").span;
            let star = self.bump().expect("checked").span;
            // `$*` takes each entry's own name and presence; a stray `as` or
            // `?` is consumed so it is reported once, here.
            if self.at_word("as") || self.at(TokenKind::Question) {
                let span = self.here();
                if self.eat_word("as") {
                    self.ident("a member name");
                }
                self.eat(TokenKind::Question);
                self.error(
                    span.to(self.last_end()),
                    "`$*` takes no `as` or `?`: it includes each entry under its own name and presence; loosen one with `$name?` after it",
                );
            }
            MemberKind::All(start.to(star))
        } else if self.eat(TokenKind::Dollar) {
            let name = self.ident("an identifier or property name");
            let alias = self.eat_word("as").then(|| self.ident("a member name"));
            let optional = self.eat(TokenKind::Question);
            MemberKind::Elided {
                name,
                alias,
                optional,
            }
        } else if self.at(TokenKind::Ident) {
            let name = self.ident("a member name");
            let optional = self.eat(TokenKind::Question);
            let ty = if self.eat(TokenKind::Colon) {
                Some(self.type_ref("a type"))
            } else if typed && self.at(TokenKind::Ident) && !self.declaration_ahead() {
                self.expected("`:` between the member name and its type");
                Some(self.type_ref("a type"))
            } else {
                None
            };
            let default = if self.eat(TokenKind::Eq) {
                self.value()
            } else {
                None
            };
            MemberKind::Field {
                name,
                optional,
                ty,
                default,
            }
        } else {
            self.expected("a member");
            return None;
        };
        Some(Member {
            doc,
            annotations,
            modifiers,
            kind,
            span: start.to(self.last_end()),
        })
    }

    fn error_entry(&mut self) -> Option<ErrorEntry> {
        if self.at_word("status") && self.kind(1) == Some(TokenKind::Number) {
            self.pos += 1;
            return Some(ErrorEntry::Status(self.number("a status code")));
        }
        if self.at_word("retryable")
            && !matches!(self.kind(1), Some(TokenKind::Colon | TokenKind::Question))
        {
            let start = self.bump().expect("checked").span;
            let throttling = self.eat_word("throttling");
            let reasons = (self.at_word("reasons") && self.kind(1) == Some(TokenKind::LBracket))
                .then(|| {
                    self.pos += 1;
                    self.ident_list()
                });
            return Some(ErrorEntry::Retryable {
                throttling,
                reasons,
                span: start.to(self.last_end()),
            });
        }
        self.typed_member().map(ErrorEntry::Member)
    }

    fn enum_value(&mut self) -> Option<EnumValue> {
        let doc = self.take_doc();
        let start = self.here();
        let annotations = self.annotations();
        let modifiers = self.modifiers();
        if !self.at(TokenKind::Ident) {
            self.expected("an enum value");
            return None;
        }
        let name = self.ident("an enum value");
        let value = if self.eat(TokenKind::Eq) {
            self.value()
        } else {
            None
        };
        Some(EnumValue {
            doc,
            annotations,
            modifiers,
            name,
            value,
            span: start.to(self.last_end()),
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

    // ---- rules -------------------------------------------------------------

    fn rule(&mut self) -> Rule {
        self.pos += 1;
        let name = self.ident("a rule name");
        let mut flags = Vec::new();
        // Flags end at the body, or at a declaration when the body is missing.
        while self.at(TokenKind::Ident) && !self.declaration_ahead() {
            flags.push(self.ident("`strict`, `exceptable` or `advice`"));
        }
        let clauses = self.braced(Self::rule_clause);
        Rule {
            name,
            flags,
            clauses,
        }
    }

    fn rule_clause(&mut self) -> Option<RuleClause> {
        let start = self.here();
        let quantifier = if self.eat_word("every") {
            Quantifier::Every
        } else if self.eat_word("no") {
            Quantifier::No
        } else {
            self.expected("`every` or `no`");
            return None;
        };
        let mut kind = Vec::new();
        while self.at(TokenKind::Ident) && !RULE_WORDS.contains(&self.text(0)) {
            kind.push(self.ident("a kind"));
        }
        if kind.is_empty() {
            self.expected("what the rule applies to, such as `operation` or `member`");
        }
        let condition = self.eat_word("where").then(|| self.expr());
        let mut requirements = Vec::new();
        while self.eat_word("must") {
            requirements.push(self.expr());
        }
        if quantifier == Quantifier::No && !requirements.is_empty() {
            self.error(
                start,
                "a `no` clause forbids what it matches; it takes `where`, not `must`",
            );
        }
        Some(RuleClause {
            quantifier,
            kind,
            condition,
            requirements,
            span: start.to(self.last_end()),
        })
    }

    fn expr(&mut self) -> Expr {
        let mut left = self.and_expr();
        while self.eat_word("or") {
            let right = self.and_expr();
            let span = left.span.to(right.span);
            left = Expr {
                kind: ExprKind::Or(Box::new(left), Box::new(right)),
                span,
            };
        }
        left
    }

    fn and_expr(&mut self) -> Expr {
        let mut left = self.not_expr();
        while self.eat_word("and") {
            let right = self.not_expr();
            let span = left.span.to(right.span);
            left = Expr {
                kind: ExprKind::And(Box::new(left), Box::new(right)),
                span,
            };
        }
        left
    }

    fn not_expr(&mut self) -> Expr {
        // Iterative, and bounded like brackets: thousands of `not`s would
        // otherwise recurse on parsing and again on dropping the tree.
        let mut starts = Vec::new();
        while self.at_word("not") {
            if starts.len() == MAX_DEPTH {
                self.error(
                    self.here(),
                    format!("more than {MAX_DEPTH} `not`s in a row"),
                );
                while self.eat_word("not") {}
                break;
            }
            starts.push(self.here());
            self.pos += 1;
        }
        let mut expr = self.atom();
        while let Some(start) = starts.pop() {
            let span = start.to(expr.span);
            expr = Expr {
                kind: ExprKind::Not(Box::new(expr)),
                span,
            };
        }
        expr
    }

    fn atom(&mut self) -> Expr {
        let start = self.here();
        if self.at(TokenKind::LParen) {
            if !self.enter() {
                self.skip_group();
                return Expr {
                    kind: ExprKind::Flag(Path {
                        head: Ref {
                            metadata: false,
                            name: Ident::missing(start),
                        },
                        rest: Vec::new(),
                        span: start,
                    }),
                    span: start.to(self.last_end()),
                };
            }
            self.pos += 1;
            let inner = self.expr();
            self.expect(TokenKind::RParen);
            self.leave();
            return Expr {
                kind: inner.kind,
                span: start.to(self.last_end()),
            };
        }
        if (self.at_word("input") || self.at_word("output")) && self.at_word_ahead(1, "has") {
            let scope = self.ident("`input` or `output`");
            self.pos += 1;
            let name = if self.eat_word("member") {
                self.ident("a member name")
            } else {
                self.expected("`member` after `input has` or `output has`");
                Ident::missing(self.here())
            };
            return Expr {
                kind: ExprKind::HasMember {
                    scope: Some(scope),
                    name,
                },
                span: start.to(self.last_end()),
            };
        }
        if self.at_word("has")
            && self.at_word_ahead(1, "member")
            && self.kind(2) == Some(TokenKind::Ident)
        {
            self.pos += 2;
            let name = self.ident("a member name");
            return Expr {
                kind: ExprKind::HasMember { scope: None, name },
                span: start.to(self.last_end()),
            };
        }
        if self.eat_word("has") {
            let kind = if self.at_word("one") && self.at_word_ahead(1, "of") {
                self.pos += 2;
                let mut refs = vec![self.reference()];
                while self.eat(TokenKind::Comma) {
                    refs.push(self.reference());
                }
                ExprKind::HasOneOf(refs)
            } else {
                ExprKind::Has(self.reference())
            };
            return Expr {
                kind,
                span: start.to(self.last_end()),
            };
        }
        if self.eat_word("addresses") {
            let resource = self.ident("a resource name");
            return Expr {
                kind: ExprKind::Addresses(resource),
                span: start.to(self.last_end()),
            };
        }
        let path = self.path();
        let op = match self.kind(0) {
            Some(TokenKind::EqEq) => Some(Operator::Eq),
            Some(TokenKind::NotEq) => Some(Operator::Ne),
            Some(TokenKind::Lt) => Some(Operator::Lt),
            Some(TokenKind::Le) => Some(Operator::Le),
            Some(TokenKind::Gt) => Some(Operator::Gt),
            Some(TokenKind::Ge) => Some(Operator::Ge),
            Some(TokenKind::Ident) => match self.text(0) {
                "in" => Some(Operator::In),
                "is" => Some(Operator::Is),
                "startsWith" => Some(Operator::StartsWith),
                "endsWith" => Some(Operator::EndsWith),
                "matches" => Some(Operator::Matches),
                "contains" => Some(Operator::Contains),
                _ => None,
            },
            _ => None,
        };
        let Some(op) = op else {
            return Expr {
                span: path.span,
                kind: ExprKind::Flag(path),
            };
        };
        self.pos += 1;
        let operand = if op == Operator::Is {
            let mut words = Vec::new();
            while self.at(TokenKind::Ident) && !RULE_WORDS.contains(&self.text(0)) {
                words.push(self.ident("a kind"));
            }
            if words.is_empty() {
                self.expected("a kind after `is`");
            }
            Operand::Words(words)
        } else {
            match self.value() {
                Some(value) => Operand::Value(value),
                None => Operand::Words(Vec::new()),
            }
        };
        Expr {
            span: start.to(self.last_end()),
            kind: ExprKind::Compare { path, op, operand },
        }
    }

    fn reference(&mut self) -> Ref {
        let metadata = self.eat(TokenKind::At);
        let name = self.ident(if metadata { "a metadata key" } else { "a name" });
        Ref { metadata, name }
    }

    fn path(&mut self) -> Path {
        let start = self.here();
        let head = if self.at(TokenKind::Ident) || self.at(TokenKind::At) {
            self.reference()
        } else {
            self.expected("a condition");
            Ref {
                metadata: false,
                name: Ident::missing(start),
            }
        };
        let mut rest = Vec::new();
        while self.at(TokenKind::Dot) && self.kind(1) == Some(TokenKind::Ident) {
            self.pos += 1;
            rest.push(self.ident("a name"));
        }
        Path {
            head,
            rest,
            span: start.to(self.last_end()),
        }
    }

    // ---- migrations --------------------------------------------------------

    fn migration(&mut self) -> Migration {
        self.pos += 1;
        let version = self.string("the new version, in quotes");
        self.expect_word("from");
        let from = self.string("the previous version, in quotes");
        let steps = self.braced(Self::step);
        Migration {
            version,
            from,
            steps,
        }
    }

    fn step(&mut self) -> Option<Step> {
        let doc = self.take_doc();
        let start = self.here();
        if !self.at(TokenKind::Ident) {
            self.expected("a migration step such as `rename` or `require`");
            return None;
        }
        let verb = self.text(0);
        let kind = match verb {
            "rename" => {
                self.pos += 1;
                let path = self.dotted("the renamed member");
                self.expect(TokenKind::Arrow);
                let to = self.ident("the new name");
                StepKind::Rename { path, to }
            }
            "require" => {
                self.pos += 1;
                let path = self.dotted("the member now required");
                let how = if self.eat_word("default") {
                    RequireHow::Default(self.value()?)
                } else {
                    RequireHow::Hook(self.hook())
                };
                StepKind::Require { path, how }
            }
            "add" => {
                self.pos += 1;
                let path = self.dotted("where the addition is");
                let name = (self.at(TokenKind::Ident) && !self.at_word("downgrade"))
                    .then(|| self.ident("the added name"));
                self.expect_word("downgrade");
                let downgrade = self.ident("what older versions see instead");
                let mapping = if self.at(TokenKind::LBrace) {
                    self.braced(|p| {
                        let to = p.ident("a field of the older shape");
                        p.expect(TokenKind::LArrow);
                        let from = p.ident("a field of the new shape");
                        Some((to, from))
                    })
                } else {
                    Vec::new()
                };
                StepKind::Add {
                    path,
                    name,
                    downgrade,
                    mapping,
                }
            }
            "move" => {
                self.pos += 1;
                let operation = self.ident("an operation name");
                self.expect_word("from");
                let method = self.ident("the old HTTP method");
                let uri = self.string("the old URI pattern");
                StepKind::Move {
                    operation,
                    method,
                    uri,
                }
            }
            "reshape" => {
                self.pos += 1;
                let path = self.dotted("the reshaped structure");
                let members = if self.at(TokenKind::LBrace) {
                    self.braced(|p| {
                        if p.at(TokenKind::Ident) {
                            Some(p.ident("a member name"))
                        } else {
                            p.expected("a member name");
                            None
                        }
                    })
                } else {
                    Vec::new()
                };
                self.expect(TokenKind::Arrow);
                let into = self.ident("the new member");
                let hook = self.hook();
                StepKind::Reshape {
                    path,
                    members,
                    into,
                    hook,
                }
            }
            "remove" => {
                self.pos += 1;
                if self.eat_word("role") {
                    StepKind::RemoveRole(self.ident("a role name"))
                } else if self.eat_word("scope") {
                    StepKind::RemoveScope(self.ident("a scope name"))
                } else {
                    if !self.eat_word("operation") {
                        self.expected("`operation`, `role` or `scope`");
                    }
                    StepKind::RemoveOperation(self.ident("an operation name"))
                }
            }
            "narrow" => {
                self.pos += 1;
                self.expect_word("role");
                StepKind::NarrowRole(self.ident("a role name"))
            }
            "behavior" => {
                self.pos += 1;
                StepKind::Behavior(self.dotted("`Operation.name`"))
            }
            "sunset" => {
                self.pos += 1;
                StepKind::Sunset(self.string("a date in quotes"))
            }
            "retype" => {
                self.pos += 1;
                let path = self.dotted("the retyped member");
                self.expect(TokenKind::Arrow);
                let to = self.ident("the new type");
                let hook = self.at_word("by").then(|| self.hook());
                StepKind::Retype { path, to, hook }
            }
            _ => {
                self.expected(
                    "a migration step: `rename`, `require`, `add`, `move`, `reshape`, \
                     `remove`, `narrow`, `behavior`, `retype` or `sunset`",
                );
                return None;
            }
        };
        Some(Step {
            doc,
            kind,
            span: start.to(self.last_end()),
        })
    }
}
