//! Typed permissions in `.cru` (docs/permissions.md §4): `permission`
//! entries on resources, `requires` and `filters` clauses on operations,
//! `@authorizationName` and `@permissionTypes`.
//!
//! This module checks what only the syntax can get wrong (tiers written
//! twice, a binding name that is no identifier, `requires none` beside
//! another clause) and resolves implicit bindings; everything that holds of
//! the IR is `crucible_ir::validate::permissions`.

use std::collections::{BTreeMap, BTreeSet};

use crucible_ir::ShapeId;
use crucible_ir::ir::permissions::Binding;
use crucible_ir::ir::{
    AssignedAt, AssignedRoles, Assigns, Condition, Mode, Permission, PermissionTypes, Requirement,
    Requirements, ResourcePermissions, Service, Tier,
};
use crucible_ir::validate::{
    FindingSeverity, PermissionFinding, attaches_not_found, derived_authorization_name,
    not_found_id,
};
use serde_json::Value as Json;

use super::{DeclRef, Lowerer, Position};
use crate::ast::{
    Annotation, AssignedRoles as AstAssignedRoles, Assignment, AssignmentKind, BindingValue,
    BodyKind, ClauseValue, Condition as Cond, ConditionKind, Decl, Ident, Key, MemberKind, OpEntry,
    Operation, RequirementKind, Resource, Value,
};
use crate::compile::FileDiagnostic;
use crate::compile::Location;
use crate::diagnostic::Diagnostic;

/// Annotations a permission entry takes.
const PERMISSION_ANNOTATIONS: &[&str] = &[
    "permissionOnly",
    "notGrantable",
    "aliasOf",
    "deprecated",
    "since",
];

impl<'a> Lowerer<'a> {
    /// One resource's permission entries, checked once whether or not a
    /// service reaches it, and kept for the service that does.
    pub(super) fn declare_permissions(&mut self, decl: DeclRef<'a>, resource: &'a Resource) {
        let file = decl.file;
        let id = self.ref_id(&resource.name.name);
        let (name, name_declared) = self.authorization_name(file, decl, resource);
        self.permission_sites.insert(
            id.clone(),
            Location {
                file,
                span: resource.name.span,
            },
        );
        if resource.permissions.is_empty() {
            if let Some(annotation) = decl
                .item
                .annotations
                .iter()
                .find(|a| a.name.name == "authorizationName")
                .filter(|_| name_declared)
            {
                self.error(
                    file,
                    annotation.span,
                    format!(
                        "permissions.name: `@authorizationName` names `{}` in grants, but it declares no permissions; remove it, or declare its permissions",
                        resource.name.name
                    ),
                );
            }
            return;
        }
        let (inherited, own) = self.identifiers(&resource.name.name);
        if own.is_empty() {
            // A check names one instance by its identifiers, and `*` binds
            // the last one. Without an identifier of its own, the last is
            // the parent's, so `R(*)` would reach every parent: a
            // cross-tenant wildcard (check 11).
            let message = match resource.parent.as_ref().filter(|_| !inherited.is_empty()) {
                Some(parent) => format!(
                    "permissions.identifier: `{}` declares permissions but no identifier of its own, so a check on it could name only its parent `{}`, and `{}(*)` every one of them; declare its identifier (`id ..`), or declare the permissions on `{}`",
                    resource.name.name, parent.name, resource.name.name, parent.name
                ),
                None => format!(
                    "permissions.identifier: `{}` declares permissions but no identifier; a permission is held on an instance, named by its identifier: declare one (`id ..`)",
                    resource.name.name
                ),
            };
            self.error(file, resource.name.span, message);
        }
        let mut permissions = Vec::new();
        for entry in &resource.permissions {
            if matches!(entry.name.name.as_str(), "none" | "pending") {
                self.error(
                    file,
                    entry.name.span,
                    format!(
                        "permissions.symbol: `{0}` cannot name a permission: `requires {0}` is the clause that says {1}",
                        entry.name.name,
                        if entry.name.name == "none" {
                            "an operation needs no permission"
                        } else {
                            "an operation's requirements are not declared yet"
                        }
                    ),
                );
            }
            self.permission_sites.insert(
                id.with_member(&entry.name.name),
                Location {
                    file,
                    span: entry.span,
                },
            );
            let mut tiers: Vec<(Tier, &str)> = Vec::new();
            if entry.modifiers.iter().any(|m| m.name == "internal") {
                tiers.push((Tier::Internal, "`internal`"));
            }
            let mut alias_of = None;
            let mut notes = Vec::new();
            for annotation in &entry.annotations {
                let word = annotation.name.name.as_str();
                match word {
                    "permissionOnly" | "notGrantable" => {
                        if !annotation.args.is_empty() {
                            self.error(file, annotation.span, format!("`@{word}` takes no arguments"));
                        }
                        let tier = if word == "permissionOnly" {
                            Tier::PermissionOnly
                        } else {
                            Tier::NotGrantable
                        };
                        if tiers.iter().any(|(t, _)| *t == tier) {
                            self.error(file, annotation.span, format!("`@{word}` is given twice"));
                        } else {
                            tiers.push((tier, if word == "permissionOnly" { "`@permissionOnly`" } else { "`@notGrantable`" }));
                        }
                    }
                    "aliasOf" => match annotation.args.as_slice() {
                        _ if alias_of.is_some() => self.error(
                            file,
                            annotation.span,
                            "`@aliasOf` is given twice; an alias has one primary",
                        ),
                        [arg] if arg.key.is_none() && matches!(arg.value, Value::Ident(_)) => {
                            let Value::Ident(primary) = &arg.value else {
                                unreachable!("matched")
                            };
                            alias_of = Some(primary.name.clone());
                        }
                        _ => self.error(
                            file,
                            annotation.span,
                            "`@aliasOf` names the primary permission's symbol: `@aliasOf(mailSend)`",
                        ),
                    },
                    "deprecated" | "since" => notes.push(annotation.clone()),
                    _ => self.error(
                        file,
                        annotation.span,
                        format!(
                            "`@{word}` does not apply to a permission; a permission takes {}",
                            PERMISSION_ANNOTATIONS
                                .iter()
                                .map(|a| format!("`@{a}`"))
                                .collect::<Vec<_>>()
                                .join(", ")
                        ),
                    ),
                }
            }
            if tiers.len() > 1 {
                self.error(
                    file,
                    entry.span,
                    format!(
                        "permissions.tier: a permission is in one tier; {} exclude each other",
                        tiers
                            .iter()
                            .map(|(_, w)| *w)
                            .collect::<Vec<_>>()
                            .join(" and ")
                    ),
                );
            }
            let notes = self
                .annotations(file, &notes, &[], Position::EnumValue)
                .notes;
            permissions.push(Permission {
                symbol: entry.name.name.clone(),
                value: entry.value.value.clone(),
                tier: tiers.first().map_or(Tier::Public, |(t, _)| *t),
                alias_of,
                docs: self.doc(file, entry.doc.as_ref()),
                notes,
            });
        }
        let identifiers = inherited.into_iter().chain(own).collect();
        let parents = Some(self.parents(&resource.name.name));
        self.declared_permissions.insert(
            id,
            ResourcePermissions {
                name,
                name_declared,
                identifiers,
                parents,
                permissions,
            },
        );
    }

    /// The resources `resource` is nested in, root first, each by what
    /// stays put when its shape is renamed: its authorization name when it
    /// declares permissions (grants store it, so a rename keeps it), else
    /// its shape name.
    fn parents(&self, resource: &str) -> Vec<String> {
        let mut chain = Vec::new();
        let mut seen = BTreeSet::from([resource.to_owned()]);
        let mut current = match self.decl(resource).map(|d| &d.item.decl) {
            Some(Decl::Resource(r)) => r.parent.as_ref().map(|p| p.name.clone()),
            _ => None,
        };
        while let Some(name) = current {
            if !seen.insert(name.clone()) {
                break;
            }
            let Some(decl) = self.decl(&name) else {
                break;
            };
            let Decl::Resource(r) = &decl.item.decl else {
                break;
            };
            chain.push(if r.permissions.is_empty() {
                name
            } else {
                // Diagnosed where the resource's own permissions are lowered.
                decl.item
                    .annotations
                    .iter()
                    .find(|a| a.name.name == "authorizationName")
                    .and_then(|a| match a.args.as_slice() {
                        [arg] if arg.key.is_none() => match &arg.value {
                            Value::Str(text) => Some(text.value.clone()),
                            _ => None,
                        },
                        _ => None,
                    })
                    .unwrap_or_else(|| derived_authorization_name(&r.name.name))
            });
            current = r.parent.as_ref().map(|p| p.name.clone());
        }
        chain.reverse();
        chain
    }

    /// `@authorizationName("inbox")`, else the shape name in lowerCamelCase.
    fn authorization_name(
        &mut self,
        file: usize,
        decl: DeclRef<'a>,
        resource: &Resource,
    ) -> (String, bool) {
        let derived = derived_authorization_name(&resource.name.name);
        let mut given = decl
            .item
            .annotations
            .iter()
            .filter(|a| a.name.name == "authorizationName");
        let Some(annotation) = given.next() else {
            return (derived, false);
        };
        for again in given {
            self.error(
                file,
                again.span,
                "`@authorizationName` is given twice; a resource has one authorization name",
            );
        }
        match annotation.args.as_slice() {
            [arg] if arg.key.is_none() => match &arg.value {
                Value::Str(name) => (name.value.clone(), true),
                _ => {
                    self.error(
                        file,
                        annotation.span,
                        "`@authorizationName` takes the name as a string: `@authorizationName(\"inbox\")`",
                    );
                    (derived, false)
                }
            },
            _ => {
                self.error(
                    file,
                    annotation.span,
                    "`@authorizationName` takes the name as a string: `@authorizationName(\"inbox\")`",
                );
                (derived, false)
            }
        }
    }

    /// The service's permissions (its reachable resources'), the facts the
    /// shared check needs, and its `@permissionTypes` enum.
    pub(super) fn collect_permissions(
        &mut self,
        reachable: &BTreeSet<String>,
    ) -> Option<PermissionTypes> {
        let decls: Vec<DeclRef<'a>> = self.decls.values().copied().collect();
        for decl in &decls {
            match &decl.item.decl {
                Decl::Resource(resource) if reachable.contains(&resource.name.name) => {
                    let id = self.ref_id(&resource.name.name);
                    let identifiers = self.identifier_types(&resource.name.name);
                    self.permission_facts
                        .resources
                        .insert(id.clone(), identifiers);
                    if let Some(permissions) = self.declared_permissions.get(&id) {
                        self.permissions.insert(id, permissions.clone());
                    }
                }
                Decl::Operation(operation) => {
                    if let Some(attachment) = &operation.attachment
                        && (matches!(attachment.role.name.as_str(), "creates" | "lists")
                            || attachment.collection)
                    {
                        let id = self.ref_id(&operation.name.name);
                        self.permission_facts.collection_operations.insert(id);
                    }
                }
                _ => {}
            }
        }
        let mut types: Option<PermissionTypes> = None;
        for decl in &decls {
            let Decl::Enum(e) = &decl.item.decl else {
                continue;
            };
            let Some(annotation) = decl
                .item
                .annotations
                .iter()
                .find(|a| a.name.name == "permissionTypes")
            else {
                continue;
            };
            let file = decl.file;
            if decl.ns != self.ns {
                // The enum is a wire contract of the service's own: one
                // from an imported package says nothing about this one.
                self.error(
                    file,
                    annotation.span,
                    format!(
                        "permissions.types: `{}` is declared in `{}`; `@permissionTypes` marks an enum of the service's own package",
                        e.name.name, decl.ns
                    ),
                );
                continue;
            }
            if let Some(first) = &types {
                self.error(
                    file,
                    annotation.span,
                    format!(
                        "permissions.types: a service has one `@permissionTypes` enum, and `{}` is one",
                        first.shape.name()
                    ),
                );
                continue;
            }
            if e.base.is_some() {
                self.error(
                    file,
                    annotation.span,
                    "permissions.types: `@permissionTypes` applies to a string enum",
                );
                continue;
            }
            let mut excluded = Vec::new();
            for arg in &annotation.args {
                match (&arg.key, &arg.value) {
                    (Some(Key::Name(key)), Value::List(items, _)) if key.name == "exclude" => {
                        for item in items {
                            match item {
                                Value::Ident(name) => excluded.push(self.ref_id(&name.name)),
                                other => self.error(
                                    file,
                                    other.span(),
                                    "`exclude` lists resources by name",
                                ),
                            }
                        }
                    }
                    _ => self.error(
                        file,
                        arg.span,
                        "`@permissionTypes` takes only `exclude: [Resource, ..]`",
                    ),
                }
            }
            let id = self.ref_id(&e.name.name);
            self.permission_sites.insert(
                id.clone(),
                Location {
                    file,
                    span: annotation.span,
                },
            );
            self.visit(&id);
            types = Some(PermissionTypes {
                shape: id,
                excluded,
            });
        }
        types
    }

    /// A resource's identifiers and their types, root to leaf.
    pub(super) fn identifier_types(&self, resource: &str) -> Vec<(String, ShapeId)> {
        let mut identifiers = Vec::new();
        for (_, r) in self.chain(resource).into_iter().rev() {
            for entry in &r.entries {
                if entry.kind == crate::ast::ResourceEntryKind::Id {
                    let ty = self
                        .type_id(&entry.ty.name.name)
                        .unwrap_or_else(|| self.ref_id(&entry.ty.name.name));
                    identifiers.push((entry.name.name.clone(), ty));
                }
            }
        }
        identifiers
    }

    /// An operation's `requires` and `filters` clauses, lowered.
    pub(super) fn requirements(
        &mut self,
        file: usize,
        id: &ShapeId,
        operation: &'a Operation,
    ) -> Requirements {
        let clauses = operation
            .entries
            .iter()
            .filter_map(|entry| match entry {
                OpEntry::Requirement(r) => Some(r),
                _ => None,
            })
            .collect();
        self.lower_requirements(file, id, Some(operation), clauses)
    }

    pub(super) fn lower_requirements(
        &mut self,
        file: usize,
        id: &ShapeId,
        operation: Option<&'a Operation>,
        clauses: Vec<&crate::ast::Requirement>,
    ) -> Requirements {
        if clauses.is_empty() {
            return Requirements::Undeclared;
        }
        let standalone: Vec<&crate::ast::Requirement> = clauses
            .iter()
            .copied()
            .filter(|c| {
                matches!(
                    c.kind,
                    RequirementKind::None(_) | RequirementKind::Pending(_)
                )
            })
            .collect();
        if let Some(first) = standalone.first() {
            if clauses.len() > 1 {
                let word = match first.kind {
                    RequirementKind::None(_) => "`requires none`",
                    _ => "`requires pending`",
                };
                for clause in clauses.iter().filter(|c| !std::ptr::eq(**c, *first)) {
                    self.error(
                        file,
                        clause.span,
                        format!(
                            "permissions.exclusive: {word} stands alone; {} with it declares no other requirement",
                            if operation.is_some() { "an operation" } else { "a channel" }
                        ),
                    );
                }
            }
            return match &first.kind {
                // The `///` is the reader-facing reason: why no permission is
                // needed, or what the handler checks per item instead.
                RequirementKind::None(_) => Requirements::None {
                    docs: self.doc(file, first.doc.as_ref()),
                    filtered: false,
                },
                RequirementKind::Pending(reason) => Requirements::Pending {
                    reason: reason.value.clone(),
                    docs: self.doc(file, first.doc.as_ref()),
                },
                _ => unreachable!("filtered"),
            };
        }
        let (own, bound) = operation
            .map(|op| self.input_identifiers(op))
            .unwrap_or_default();
        if own.is_some() {
            self.permission_facts
                .identifier_members
                .insert(id.clone(), bound.clone());
        }
        let member_of = |identifier: &str| -> Vec<String> {
            vec![
                bound
                    .get(identifier)
                    .map_or(identifier, String::as_str)
                    .to_owned(),
            ]
        };
        let mut lowered = Vec::new();
        for clause in clauses {
            let index = lowered.len();
            let (mode, permission, resource_name, target, when) = match &clause.kind {
                RequirementKind::Filters {
                    permission,
                    resource,
                } => (Mode::Filter, permission, Some(resource), None, None),
                RequirementKind::Requires {
                    permission,
                    target,
                    when,
                    handler,
                } => {
                    let mode = if handler.is_some() {
                        Mode::Handler
                    } else {
                        Mode::Check
                    };
                    (
                        mode,
                        permission,
                        target.as_ref().map(|t| &t.resource),
                        target.as_ref(),
                        when.as_ref(),
                    )
                }
                _ => unreachable!("standalone clauses returned above"),
            };
            let attachment = operation.and_then(|op| op.attachment.as_ref());
            let resource = match (resource_name, attachment) {
                (Some(name), _) => {
                    // The refusal is what a caller of the operation reads: a
                    // 403 names the resource type and a 404 the resource.
                    if self.decl(id.name()).is_some_and(|d| !d.item.is_internal())
                        && self.decl(&name.name).is_some_and(|d| {
                            matches!(d.item.decl, Decl::Resource(_)) && d.item.is_internal()
                        })
                    {
                        self.error(
                            file,
                            clause.span,
                            format!(
                                "permissions.internal-resource: `{}` is internal, and `{}` is part of the external contract: its requirement would name an internal resource to its callers; make the {} `internal`",
                                name.name, id.name(), if operation.is_some() { "operation" } else { "channel" }
                            ),
                        );
                    }
                    self.ref_id(&name.name)
                }
                (None, Some(attachment)) => {
                    let collection = matches!(attachment.role.name.as_str(), "creates" | "lists")
                        || attachment.collection;
                    if collection && mode != Mode::Handler {
                        self.error(
                            file,
                            clause.span,
                            format!(
                                "permissions.target: `{}` is a collection operation, so it has no `{}` instance: write `on {}(*)` to require it on every one, or name a parent",
                                id.name(), attachment.resource.name, attachment.resource.name
                            ),
                        );
                        continue;
                    }
                    self.ref_id(&attachment.resource.name)
                }
                (None, None) => {
                    self.error(
                        file,
                        clause.span,
                        format!(
                            "permissions.target: `{}` is attached to no resource, so name the one the permission is on: `requires {} on Resource`",
                            id.name(), permission.name
                        ),
                    );
                    continue;
                }
            };
            let identifiers: Vec<String> = self
                .permission_facts
                .resources
                .get(&resource)
                .map(|ids| ids.iter().map(|(n, _)| n.clone()).collect())
                .unwrap_or_else(|| {
                    let (inherited, own) = self.identifiers(resource.name());
                    inherited.into_iter().chain(own).collect()
                });
            // Written bindings: named ones by identifier, an unnamed one
            // binds the resource's own (last) identifier.
            let mut written: BTreeMap<String, Binding> = BTreeMap::new();
            let mut unnamed = 0;
            for arg in target
                .and_then(|t| t.bindings.as_ref())
                .map(Vec::as_slice)
                .unwrap_or_default()
            {
                let binding = match &arg.value {
                    BindingValue::All(_) => Binding::All,
                    BindingValue::Label(label) => {
                        if !bound.contains_key(&label.name) {
                            let binds = if bound.is_empty() {
                                "the input binds no identifier".to_owned()
                            } else {
                                format!(
                                    "the input binds {}",
                                    bound
                                        .keys()
                                        .map(|i| format!("`${i}`"))
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                )
                            };
                            self.error(
                                file,
                                label.span,
                                format!(
                                    "permissions.binding: `${}` names an identifier the input binds, and {binds}; bind any other member by its path: `{}`",
                                    label.name, label.name
                                ),
                            );
                        }
                        Binding::Member(member_of(&label.name))
                    }
                    BindingValue::Path(path) => {
                        Binding::Member(path.parts.iter().map(|p| p.name.clone()).collect())
                    }
                };
                let identifier = match &arg.name {
                    Some(name) => {
                        if !identifiers.contains(&name.name) {
                            self.error(
                                file,
                                name.span,
                                format!(
                                    "permissions.binding: `{}` has no identifier `{}`; its identifiers are {}",
                                    resource.name(),
                                    name.name,
                                    identifiers.iter().map(|i| format!("`{i}`")).collect::<Vec<_>>().join(", ")
                                ),
                            );
                            continue;
                        }
                        name.name.clone()
                    }
                    None => {
                        unnamed += 1;
                        if unnamed > 1 {
                            self.error(
                                file,
                                arg.span,
                                "permissions.binding: one binding may go unnamed, and it binds the resource's own identifier; name the others: `workspaceId: $workspaceId`",
                            );
                            continue;
                        }
                        // No identifier at all: the resource is unknown or
                        // declares none, which the declaration's own
                        // diagnostic or the shared check reports.
                        match identifiers.last() {
                            Some(last) => last.clone(),
                            None => continue,
                        }
                    }
                };
                if written.insert(identifier.clone(), binding).is_some() {
                    self.error(
                        file,
                        arg.span,
                        format!("permissions.binding: `{identifier}` is bound twice; bind each identifier once"),
                    );
                }
            }
            let last = identifiers.len().saturating_sub(1);
            let mut bindings = Vec::new();
            for (position, identifier) in identifiers.iter().enumerate() {
                let binding = match written.remove(identifier) {
                    Some(binding) => binding,
                    None if mode == Mode::Handler => continue,
                    None if mode == Mode::Filter && position == last => Binding::All,
                    None => Binding::Member(member_of(identifier)),
                };
                bindings.push(binding);
            }
            let when = match when {
                Some(condition) => match self.condition(file, condition) {
                    Some(lowered) => Some(lowered),
                    // Reported already. The clause is left out rather than
                    // kept without its condition, which would require the
                    // permission on every request.
                    None => continue,
                },
                None => None,
            };
            self.requirement_sites.insert(
                (id.clone(), index),
                Location {
                    file,
                    span: clause.span,
                },
            );
            lowered.push(Requirement {
                mode,
                resource,
                permission: permission.name.clone(),
                bindings,
                when,
                docs: self.doc(file, clause.doc.as_ref()),
            });
        }
        if lowered.is_empty() {
            // Every clause is reported already. `Undeclared` keeps the
            // editor's best-effort IR from reading as "needs no permission",
            // and the operation is not also told it says nothing.
            self.unlowered_requirements.insert(id.clone());
            return Requirements::Undeclared;
        }
        Requirements::List {
            clauses: lowered,
            filtered: false,
        }
    }

    /// The identifiers the input binds: those of the operation's own
    /// resource, inherited ones included, each by the member `$name` (or
    /// its `as` spelling), else by a member of that name, as identifier to
    /// member; and the own resource. `$x` names one of these (check 10); any
    /// other member is bound by its path.
    fn input_identifiers(
        &self,
        operation: &'a Operation,
    ) -> (Option<ShapeId>, BTreeMap<String, String>) {
        let input = operation.entries.iter().find_map(|entry| match entry {
            OpEntry::Body(body) if body.kind == BodyKind::Input => Some(body),
            _ => None,
        });
        let own = operation
            .attachment
            .as_ref()
            .map(|a| self.ref_id(&a.resource.name));
        let chain: Vec<String> = match &own {
            Some(own) => match self.permission_facts.resources.get(own) {
                Some(ids) => ids.iter().map(|(n, _)| n.clone()).collect(),
                None => {
                    let (inherited, own) = self.identifiers(own.name());
                    inherited.into_iter().chain(own).collect()
                }
            },
            None => Vec::new(),
        };
        let mut bound: BTreeMap<String, String> = BTreeMap::new();
        for member in input.map(|b| b.members.as_slice()).unwrap_or_default() {
            match &member.kind {
                MemberKind::Elided { name, alias, .. } if chain.contains(&name.name) => {
                    bound.insert(
                        name.name.clone(),
                        alias.as_ref().unwrap_or(name).name.clone(),
                    );
                }
                MemberKind::Field { name, .. } if chain.contains(&name.name) => {
                    bound
                        .entry(name.name.clone())
                        .or_insert_with(|| name.name.clone());
                }
                _ => {}
            }
        }
        (own, bound)
    }

    /// The operation's `assigns` clause (docs/roles.md §4.5): one at most,
    /// its `at` target bound as a `requires` target is. What holds of the
    /// lowered clause (the member carries roles, the target's paths exist,
    /// `roles.unassigned`) is `crucible_ir::validate::roles`.
    pub(super) fn assigns(
        &mut self,
        file: usize,
        id: &ShapeId,
        operation: &'a Operation,
    ) -> Option<Assigns> {
        let clauses: Vec<&'a Assignment> = operation
            .entries
            .iter()
            .filter_map(|entry| match entry {
                OpEntry::Assigns(a) => Some(a),
                _ => None,
            })
            .collect();
        let first = clauses.first().copied()?;
        for extra in &clauses[1..] {
            self.error(
                file,
                extra.span,
                "roles.assigns: an operation has one `assigns` clause; a replacement that grants and revokes is one clause, whose handler checks both",
            );
        }
        self.role_sites.insert(
            crucible_ir::validate::RoleSite::Assigns(id.clone()),
            Location {
                file,
                span: first.span,
            },
        );
        let docs = self.doc(file, first.doc.as_ref());
        let (roles, target) = match &first.kind {
            AssignmentKind::None { reason, .. } => {
                return Some(Assigns::None {
                    reason: reason.value.clone(),
                    docs,
                });
            }
            AssignmentKind::Roles { roles, at } => (roles, at),
        };
        let roles = match roles {
            AstAssignedRoles::Loaded(_) => AssignedRoles::Loaded,
            AstAssignedRoles::Member(path) => {
                AssignedRoles::Member(path.parts.iter().map(|p| p.name.clone()).collect())
            }
        };
        let (_, bound) = self.input_identifiers(operation);
        let resource = self.ref_id(&target.resource.name);
        let identifiers: Vec<String> = self
            .permission_facts
            .resources
            .get(&resource)
            .map(|ids| ids.iter().map(|(n, _)| n.clone()).collect())
            .unwrap_or_else(|| {
                let (inherited, own) = self.identifiers(resource.name());
                inherited.into_iter().chain(own).collect()
            });
        let member_of = |identifier: &str| -> Vec<String> {
            vec![
                bound
                    .get(identifier)
                    .map_or(identifier, String::as_str)
                    .to_owned(),
            ]
        };
        let mut written: BTreeMap<String, Binding> = BTreeMap::new();
        let mut unnamed = 0;
        for arg in target.bindings.as_deref().unwrap_or_default() {
            let binding = match &arg.value {
                BindingValue::All(_) => Binding::All,
                BindingValue::Label(label) => {
                    if !bound.contains_key(&label.name) {
                        self.error(
                            file,
                            label.span,
                            format!(
                                "roles.assigns: `${}` names an identifier the input binds, and it binds no such identifier; bind any other member by its path: `{}`",
                                label.name, label.name
                            ),
                        );
                    }
                    Binding::Member(member_of(&label.name))
                }
                BindingValue::Path(path) => {
                    Binding::Member(path.parts.iter().map(|p| p.name.clone()).collect())
                }
            };
            let identifier = match &arg.name {
                Some(name) if identifiers.contains(&name.name) => name.name.clone(),
                Some(name) => {
                    self.error(
                        file,
                        name.span,
                        format!(
                            "roles.assigns: `{}` has no identifier `{}`; its identifiers are {}",
                            resource.name(),
                            name.name,
                            identifiers
                                .iter()
                                .map(|i| format!("`{i}`"))
                                .collect::<Vec<_>>()
                                .join(", ")
                        ),
                    );
                    continue;
                }
                None => {
                    unnamed += 1;
                    if unnamed > 1 {
                        self.error(
                            file,
                            arg.span,
                            "roles.assigns: one binding may go unnamed, and it binds the resource's own identifier; name the others: `organizationId: $organizationId`",
                        );
                        continue;
                    }
                    match identifiers.last() {
                        Some(last) => last.clone(),
                        None => continue,
                    }
                }
            };
            if written.insert(identifier.clone(), binding).is_some() {
                self.error(
                    file,
                    arg.span,
                    format!(
                        "roles.assigns: `{identifier}` is bound twice; bind each identifier once"
                    ),
                );
            }
        }
        let bindings = identifiers
            .iter()
            .map(|identifier| {
                written
                    .remove(identifier)
                    .unwrap_or_else(|| Binding::Member(member_of(identifier)))
            })
            .collect();
        Some(Assigns::Roles {
            roles,
            at: AssignedAt { resource, bindings },
            docs,
        })
    }

    fn condition(&mut self, file: usize, condition: &Cond) -> Option<Condition> {
        let path = |dotted: &crate::ast::Dotted| -> Vec<String> {
            dotted.parts.iter().map(|p| p.name.clone()).collect()
        };
        Some(match &condition.kind {
            ConditionKind::Has(p) => Condition::Has(path(p)),
            ConditionKind::Equals(p, value) => {
                Condition::Equals(path(p), self.compared(file, value)?)
            }
            ConditionKind::In(p, value) => {
                let Value::List(items, _) = value else {
                    self.error(
                        file,
                        value.span(),
                        "`in` takes a list: `kind in [\"a\", \"b\"]`",
                    );
                    return None;
                };
                let mut values = Vec::new();
                for item in items {
                    values.push(self.compared(file, item)?);
                }
                Condition::In(path(p), values)
            }
            ConditionKind::And(parts) | ConditionKind::Or(parts) => {
                let mut lowered = Vec::new();
                for part in parts {
                    lowered.push(self.condition(file, part)?);
                }
                if matches!(condition.kind, ConditionKind::And(_)) {
                    Condition::And(lowered)
                } else {
                    Condition::Or(lowered)
                }
            }
            ConditionKind::Not(inner) => Condition::Not(Box::new(self.condition(file, inner)?)),
        })
    }

    /// A value a condition compares with: a string, number, `true` or `false`.
    fn compared(&mut self, file: usize, value: &Value) -> Option<Json> {
        match value {
            Value::Str(s) => Some(Json::String(s.value.clone())),
            Value::Number(n) => self.number(file, n).map(Json::Number),
            Value::Ident(i) if i.name == "true" => Some(Json::Bool(true)),
            Value::Ident(i) if i.name == "false" => Some(Json::Bool(false)),
            other => {
                self.error(
                    file,
                    other.span(),
                    "permissions.condition: a condition compares with a string, a number, `true` or `false`",
                );
                None
            }
        }
    }

    /// `notFound X` in the service: the service's own 404, which check 17
    /// attaches instead of the framework's. An error of the service's own
    /// package; its status is the shared check's.
    pub(super) fn designate_not_found(&mut self, file: usize, name: &Ident) {
        let problem = match self.decl(&name.name) {
            Some(decl) if matches!(decl.item.decl, Decl::Error(_)) && decl.ns == self.ns => {
                let id = self.ref_id(&name.name);
                // It travels in responses, so its members take the
                // response timestamp format.
                self.http_outputs.insert(id.clone());
                self.visit(&id);
                self.not_found = Some(id);
                return;
            }
            Some(decl) if matches!(decl.item.decl, Decl::Error(_)) => format!(
                "permissions.not-found-error: `{}` is declared in `{}`; the service's not-found error is an error of its own package",
                name.name, decl.ns
            ),
            _ => format!(
                "permissions.not-found-error: `{}` is not an error; `notFound` names the error the service answers a missing resource with",
                name.name
            ),
        };
        self.error(file, name.span, problem);
    }

    /// Check 17: the service's not-found error (its own, or the framework
    /// NotFound) joins the operation's own errors.
    pub(super) fn attach_not_found(
        &mut self,
        requirements: &Requirements,
        own: usize,
        errors: &mut Vec<ShapeId>,
    ) {
        if !attaches_not_found(self.not_found.is_some(), requirements, &self.permissions) {
            return;
        }
        let id = match &self.not_found {
            Some(id) => id.clone(),
            None => {
                let id = not_found_id();
                let bundled = self.decl(id.name()).is_some_and(|decl| {
                    decl.ns == id.namespace() && matches!(decl.item.decl, Decl::Error(_))
                });
                // Without it the shared check reports the missing import.
                if !bundled {
                    return;
                }
                id
            }
        };
        if !errors.contains(&id) {
            self.visit(&id);
            errors.insert(own.min(errors.len()), id);
        }
    }

    /// The shared checks, each finding reported at the clause, permission or
    /// resource it is about.
    pub(super) fn check_permissions(&mut self, service: &Service) {
        // Check 10 compares a binding's type with the identifier's, which
        // the IR holds only when some member uses it: lower the missing
        // ones for the check alone, so they do not enter the IR.
        let missing: Vec<ShapeId> = self
            .permission_facts
            .resources
            .iter()
            .filter(|(id, _)| service.permissions.contains_key(id))
            .flat_map(|(_, identifiers)| identifiers.iter().map(|(_, ty)| ty.clone()))
            .filter(|ty| service.shape(ty).is_none())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let findings = if missing.is_empty() {
            crucible_ir::validate::permissions(service, &self.permission_facts)
        } else {
            let mut probe = service.clone();
            for ty in missing {
                self.visit(&ty);
                if let Some(shape) = self.shapes.get(&ty) {
                    probe.shapes.insert(ty, shape.clone());
                }
            }
            crucible_ir::validate::permissions(&probe, &self.permission_facts)
        };
        self.service_findings.clone_from(&findings);
        self.report_permission_findings(findings);
    }

    /// The shared checks of what the service does not reach: operations
    /// and resources checked in its context (`check_unreached`), as drafts
    /// of it. `probe` holds just those operations and every shape. What
    /// another service of the package reaches is not a draft of this one:
    /// it is checked when that service compiles. A resource no service
    /// reaches still takes part, both as what a draft operation names and
    /// for its own vocabulary. Findings already reported with the service
    /// are not repeated, and `permissions.unrequired` is not reported: the
    /// probe holds none of the service's requirements.
    pub(super) fn check_unreached_permissions(&mut self, probe: &Service) {
        let others = self.reached_by_other_services(probe.id.name());
        let mut drafts = probe.clone();
        drafts.operations.retain(|op| !others.contains(&op.id));
        drafts
            .channels
            .retain(|channel| !others.contains(&channel.id));
        // The enum names the service's resources; a draft is not one yet.
        drafts.permission_types = None;
        for (id, permissions) in &self.declared_permissions {
            if !others.contains(id) {
                drafts
                    .permissions
                    .entry(id.clone())
                    .or_insert_with(|| permissions.clone());
            }
        }
        let mut facts = self.permission_facts.clone();
        let decls: Vec<DeclRef<'a>> = self.decls.values().copied().collect();
        // Imported resources too: an unreached operation may name one.
        for decl in decls {
            if let Decl::Resource(resource) = &decl.item.decl {
                let id = self.ref_id(&resource.name.name);
                facts
                    .resources
                    .entry(id)
                    .or_insert_with(|| self.identifier_types(&resource.name.name));
            }
        }
        // Whether every operation must say something is the service's
        // question: a resource it does not reach does not make it ask.
        let declares = !self.permissions.is_empty();
        let findings = crucible_ir::validate::permissions(&drafts, &facts)
            .into_iter()
            .filter(|finding| {
                !self.service_findings.contains(finding)
                    && !others.contains(&finding.shape.root())
                    && finding.code != "permissions.unrequired"
                    && (declares || finding.code != "permissions.undeclared")
            })
            .collect();
        self.report_permission_findings(findings);
    }

    /// The operations, channels and resources other services reach:
    /// the declarations they list, the resources under the roots they list,
    /// and the operations attached to those resources.
    fn reached_by_other_services(&self, chosen: &str) -> BTreeSet<ShapeId> {
        let mut operations: BTreeSet<&str> = BTreeSet::new();
        let mut channels: BTreeSet<&str> = BTreeSet::new();
        let mut roots: BTreeSet<&str> = BTreeSet::new();
        for decl in self.decls.values() {
            let Decl::Service(block) = &decl.item.decl else {
                continue;
            };
            if decl.ns != self.ns || block.name.name == chosen {
                continue;
            }
            for clause in &block.clauses {
                let into = match clause.name.name.as_str() {
                    "operations" => &mut operations,
                    "channels" => &mut channels,
                    "resources" => &mut roots,
                    _ => continue,
                };
                if let ClauseValue::Value(Value::List(values, _)) = &clause.value {
                    into.extend(values.iter().filter_map(|value| match value {
                        Value::Ident(name) => Some(name.name.as_str()),
                        _ => None,
                    }));
                }
            }
        }
        let mut reached = BTreeSet::new();
        if operations.is_empty() && channels.is_empty() && roots.is_empty() {
            return reached;
        }
        let under_root = |resource: &str| {
            self.chain(resource)
                .iter()
                .any(|(_, r)| roots.contains(r.name.name.as_str()))
        };
        for decl in self.decls.values() {
            if decl.ns != self.ns {
                continue;
            }
            match &decl.item.decl {
                Decl::Channel(channel) if channels.contains(channel.name.name.as_str()) => {
                    reached.insert(self.ref_id(&channel.name.name));
                }
                Decl::Resource(resource) if under_root(&resource.name.name) => {
                    reached.insert(self.ref_id(&resource.name.name));
                }
                Decl::Operation(operation)
                    if operations.contains(operation.name.name.as_str())
                        || operation
                            .attachment
                            .as_ref()
                            .is_some_and(|a| under_root(&a.resource.name)) =>
                {
                    reached.insert(self.ref_id(&operation.name.name));
                }
                _ => {}
            }
        }
        reached
    }

    fn report_permission_findings(&mut self, findings: Vec<PermissionFinding>) {
        for finding in findings {
            if finding.code == "permissions.undeclared"
                && self.unlowered_requirements.contains(&finding.shape)
            {
                continue;
            }
            let location = finding
                .requirement
                .and_then(|index| self.requirement_sites.get(&(finding.shape.clone(), index)))
                .or_else(|| self.permission_sites.get(&finding.shape))
                .or_else(|| self.source_map.get(&finding.shape))
                .copied();
            let message = finding.text();
            let diagnostic = match (location, finding.severity) {
                (Some(Location { span, .. }), FindingSeverity::Error) => {
                    Diagnostic::new(span, message)
                }
                (Some(Location { span, .. }), FindingSeverity::Warning) => {
                    Diagnostic::warning(span, message)
                }
                (Some(Location { span, .. }), FindingSeverity::Advice) => {
                    Diagnostic::advice(span, message)
                }
                // A severity added later reads as a warning until it is mapped.
                (Some(Location { span, .. }), _) => Diagnostic::warning(span, message),
                (None, severity) => {
                    let message = format!("{}: {message}", finding.shape);
                    let span = crate::span::Span::default();
                    match severity {
                        FindingSeverity::Error => Diagnostic::new(span, message),
                        FindingSeverity::Advice => Diagnostic::advice(span, message),
                        _ => Diagnostic::warning(span, message),
                    }
                }
            };
            self.diagnostics.push(FileDiagnostic {
                file: location.map(|l| l.file),
                diagnostic,
            });
        }
    }
}

/// Whether an annotation on a resource is one the compiler supports there.
pub(super) fn resource_annotation(annotation: &Annotation) -> bool {
    annotation.name.name == "authorizationName"
}

#[cfg(test)]
mod tests {
    use crate::compile::Package;
    use crate::parse;

    /// Only bundled packages are imported today, and none marks an enum,
    /// so a `.cru` package cannot reach this; lowering is driven directly.
    #[test]
    fn a_permission_types_enum_of_another_package_is_refused() {
        let own = "service Shop {\n    version \"1\"\n    protocol json\n    auth bearer\n    operations []\n}\n";
        let other = "@permissionTypes\nenum Kinds {\n    store = \"store\"\n}\n";
        let package = Package::new("example.shop", Vec::new());
        let parsed = vec![parse(own), parse(other)];
        let namespaces = vec!["example.shop".to_owned(), "example.other".to_owned()];
        let diagnostics = super::super::lower(&package, &parsed, &namespaces, None).diagnostics;
        let messages: Vec<&str> = diagnostics
            .iter()
            .map(|d| d.diagnostic.message.as_str())
            .collect();
        assert!(
            messages.contains(
                &"permissions.types: `Kinds` is declared in `example.other`; `@permissionTypes` marks an enum of the service's own package"
            ),
            "{messages:#?}"
        );
    }
}
