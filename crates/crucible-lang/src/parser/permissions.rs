use super::{ENTRY_MODIFIERS, MAX_DEPTH, Parser, ResourceItem};
use crate::ast::{
    Annotation, AssignedRoles, Assignment, AssignmentKind, BindingArg, BindingValue, Condition,
    ConditionKind, Doc, PermissionEntry, Requirement, RequirementKind, Resource, ResourceEntry,
    ResourceEntryKind, Target,
};
use crate::lexer::TokenKind;
use crate::span::Span;

impl<'s> Parser<'s> {
    pub(super) fn resource(&mut self) -> Resource {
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
    pub(super) fn requirement(&mut self, doc: Option<Doc>, start: Span) -> Requirement {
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
    pub(super) fn assignment(&mut self, doc: Option<Doc>, start: Span) -> Assignment {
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
}
