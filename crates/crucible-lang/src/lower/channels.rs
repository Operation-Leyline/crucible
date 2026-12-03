use std::collections::{BTreeMap, BTreeSet};

use crucible_ir::ShapeId;
use crucible_ir::ir::{AuthScheme, Channel};

use super::{DeclRef, Lowerer, Position, builtin};
use crate::ast::{ChannelEntry, Decl, Ident, RequirementKind};

impl<'a> Lowerer<'a> {
    pub(super) fn channels(
        &mut self,
        file: usize,
        listed: Option<Vec<&Ident>>,
        single_service: bool,
        default_auth: &[ShapeId],
        auth_schemes: &mut BTreeMap<ShapeId, AuthScheme>,
    ) -> Vec<Channel> {
        let own_files = self.own_files;
        let own = |decl: &DeclRef<'_>| {
            decl.file < own_files && matches!(decl.item.decl, Decl::Channel(_))
        };
        let declarations: Vec<_> = if let Some(names) = listed {
            let mut seen = BTreeSet::new();
            names
                .into_iter()
                .filter_map(|name| {
                    if !seen.insert(name.name.as_str()) {
                        self.error(file, name.span, format!("`{}` is listed twice", name.name));
                        return None;
                    }
                    let decl = self.decl(&name.name).filter(own);
                    if decl.is_none() {
                        self.error(
                            file,
                            name.span,
                            format!("`{}` is not a channel of this package", name.name),
                        );
                    }
                    decl
                })
                .collect()
        } else {
            let declarations: Vec<_> = self
                .decls
                .values()
                .filter(|decl| own(decl))
                .copied()
                .collect();
            if !single_service && !declarations.is_empty() {
                self.error(file, self.decl(&self.service_name).expect("selected service").item.span,
                    "a service in a package with several services names its channels: write `channels [..]`");
                return Vec::new();
            }
            declarations
        };
        let mut channels: Vec<_> = declarations
            .into_iter()
            .filter_map(|decl| self.channel(decl, default_auth, auth_schemes))
            .collect();
        channels.sort_by(|a, b| a.id.cmp(&b.id));
        channels
    }

    /// Lower drafts for diagnostics without adding them to the service contract.
    pub(super) fn unreached_channels(
        &mut self,
        reached: &[Channel],
        default_auth: &[ShapeId],
        auth_schemes: &mut BTreeMap<ShapeId, AuthScheme>,
    ) -> Vec<Channel> {
        let declarations: Vec<_> = self
            .decls
            .values()
            .filter(|decl| {
                decl.file < self.own_files
                    && matches!(&decl.item.decl, Decl::Channel(channel)
                if !reached.iter().any(|bound| bound.id.name() == channel.name.name))
            })
            .copied()
            .collect();
        declarations
            .into_iter()
            .filter_map(|decl| self.channel(decl, default_auth, auth_schemes))
            .collect()
    }

    fn channel(
        &mut self,
        decl: DeclRef<'a>,
        default_auth: &[ShapeId],
        auth_schemes: &mut BTreeMap<ShapeId, AuthScheme>,
    ) -> Option<Channel> {
        let Decl::Channel(channel) = &decl.item.decl else {
            unreachable!("selected channel");
        };
        let file = decl.file;
        let id = self.ref_id(&channel.name.name);
        self.locate(id.clone(), file, decl.item.span);
        let modifiers = self.modifiers(file, decl.item, &["internal", "anonymous"]);
        let notes = self
            .annotations(
                file,
                &decl.item.annotations,
                &decl.item.modifiers,
                Position::Shape("channel"),
            )
            .notes;

        let mut path = None;
        let mut client_message = None;
        let mut server_message = None;
        let mut bearer = false;
        let mut clauses = Vec::new();
        for entry in &channel.entries {
            match entry {
                ChannelEntry::Path(value) => {
                    self.locate(id.with_member("path"), file, value.span);
                    if path.replace(value.value.clone()).is_some() {
                        self.error(file, value.span, "a channel has one `path` clause");
                    }
                }
                ChannelEntry::ClientMessage(name) | ChannelEntry::ServerMessage(name) => {
                    let (direction, slot) = if matches!(entry, ChannelEntry::ClientMessage(_)) {
                        ("client", &mut client_message)
                    } else {
                        ("server", &mut server_message)
                    };
                    if slot.replace(name).is_some() {
                        self.error(
                            file,
                            name.span,
                            format!("a channel has one `{direction} message` clause"),
                        );
                    }
                }
                ChannelEntry::Requirement(clause) => {
                    if matches!(&clause.kind, RequirementKind::Requires { permission, target: None, when: None, handler: None } if permission.name == "bearer")
                    {
                        if bearer {
                            self.error(
                                file,
                                clause.span,
                                "a channel has one `requires bearer` clause",
                            );
                        }
                        if modifiers.contains("anonymous") {
                            self.error(
                                file,
                                clause.span,
                                "an anonymous channel cannot require bearer authentication",
                            );
                        }
                        bearer = true;
                    } else {
                        clauses.push(clause.as_ref());
                    }
                }
            }
        }
        let auth = if modifiers.contains("anonymous") {
            Vec::new()
        } else if bearer {
            let scheme = builtin("httpBearerAuth");
            auth_schemes.insert(scheme.clone(), AuthScheme::Bearer);
            vec![scheme]
        } else {
            default_auth.to_vec()
        };
        let requirements = self.lower_requirements(file, &id, None, clauses);
        let docs = self.doc(file, decl.item.doc.as_ref());
        if path.is_none() {
            self.error(file, channel.name.span, "a channel declares its `path`");
        }
        let client_message = self.channel_message(file, &channel.name, client_message, "client");
        let server_message = self.channel_message(file, &channel.name, server_message, "server");
        Some(Channel {
            id,
            internal: modifiers.contains("internal"),
            path: path?,
            docs,
            notes,
            auth,
            anonymous: modifiers.contains("anonymous"),
            requirements,
            client_message: client_message?,
            server_message: server_message?,
        })
    }

    fn channel_message(
        &mut self,
        file: usize,
        channel: &Ident,
        name: Option<&Ident>,
        direction: &str,
    ) -> Option<ShapeId> {
        let Some(name) = name else {
            self.error(
                file,
                channel.span,
                format!("a channel declares its `{direction} message` union"),
            );
            return None;
        };
        if !self
            .decl(&name.name)
            .is_some_and(|decl| matches!(decl.item.decl, Decl::Union(_)))
        {
            self.error(
                file,
                name.span,
                format!(
                    "`{direction} message` must name a union; `{}` is not a union",
                    name.name
                ),
            );
            return None;
        }
        let target = self.ref_id(&name.name);
        self.named_types.insert(target.clone());
        self.visit(&target);
        Some(target)
    }
}
