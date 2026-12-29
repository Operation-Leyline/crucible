use super::Parser;
use crate::ast::{
    GrantList, RoleDecl, RoleEntry, RoleEntryKind, RoleGrant, ScopeDecl, ScopeTarget,
};
use crate::lexer::TokenKind;

impl<'s> Parser<'s> {
    // ---- roles and scopes (docs/roles.md §4) --------------------------------

    /// `scope name = "value" on R | R(*) | service`, at `scope`.
    pub(super) fn scope_decl(&mut self) -> ScopeDecl {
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
    pub(super) fn role_decl(&mut self) -> RoleDecl {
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
}
