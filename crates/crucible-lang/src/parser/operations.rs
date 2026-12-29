use super::Parser;
use crate::ast::{
    Attachment, Body, BodyKind, Call, EnumValue, ErrorEntry, Example, ExamplePart, Http, Member,
    MemberKind, OpEntry, Operation,
};
use crate::lexer::TokenKind;

impl<'s> Parser<'s> {
    pub(super) fn operation(&mut self) -> Operation {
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

    pub(super) fn channel_entry(&mut self) -> Option<crate::ast::ChannelEntry> {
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

    pub(super) fn op_entry(&mut self) -> Option<OpEntry> {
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
    pub(super) fn typed_member(&mut self) -> Option<Member> {
        self.member_in(true)
    }

    /// A union arm, which may have no type.
    pub(super) fn member(&mut self) -> Option<Member> {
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

    pub(super) fn error_entry(&mut self) -> Option<ErrorEntry> {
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

    pub(super) fn enum_value(&mut self) -> Option<EnumValue> {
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
}
