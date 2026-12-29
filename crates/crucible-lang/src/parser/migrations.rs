use super::Parser;
use crate::ast::{Migration, RequireHow, Step, StepKind};
use crate::lexer::TokenKind;

impl<'s> Parser<'s> {
    pub(super) fn migration(&mut self) -> Migration {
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
