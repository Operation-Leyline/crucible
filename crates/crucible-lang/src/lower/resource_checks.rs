use std::collections::{BTreeMap, BTreeSet};

use crucible_ir::ShapeId;
use crucible_ir::ir::Mutability;

use super::{
    DOC_NOTES, DeclRef, LIFECYCLE, Lowerer, Position, ROLES, builtin, entry_mutability,
    mutability_keyword, permissions, view_of,
};
use crate::ast::{
    Annotation, Attachment, Body, BodyKind, Decl, Member, MemberKind, OpEntry, Operation, Resource,
    ResourceEntry, ResourceEntryKind,
};

impl<'a> Lowerer<'a> {
    /// The identifiers of `resource`: its parents' first, then its own.
    pub(super) fn identifiers(&self, resource: &str) -> (Vec<String>, Vec<String>) {
        let mut chain = Vec::new();
        let mut current = Some(resource.to_owned());
        let mut seen = BTreeSet::new();
        while let Some(name) = current {
            if !seen.insert(name.clone()) {
                break;
            }
            let Some(Decl::Resource(r)) = self.decl(&name).map(|d| &d.item.decl) else {
                break;
            };
            chain.push(r);
            current = r.parent.as_ref().map(|p| p.name.clone());
        }
        let ids = |r: &Resource| -> Vec<String> {
            r.entries
                .iter()
                .filter(|e| e.kind == ResourceEntryKind::Id)
                .map(|e| e.name.name.clone())
                .collect()
        };
        let own = chain.first().map(|r| ids(r)).unwrap_or_default();
        let inherited = chain.iter().skip(1).rev().flat_map(|r| ids(r)).collect();
        (inherited, own)
    }

    /// Decision 31: what a resource declares, checked once whether or not a
    /// service reaches it; and decision 32's one operation per lifecycle role.
    pub(super) fn check_resources(&mut self) {
        let decls: Vec<DeclRef<'a>> = self.decls.values().copied().collect();
        for decl in &decls {
            let Decl::Resource(resource) = &decl.item.decl else {
                continue;
            };
            let file = decl.file;
            self.modifiers(file, decl.item, &["internal"]);
            let internal = decl.item.is_internal();
            if let Some(annotation) = decl.item.annotations.iter().find(|a| {
                !permissions::resource_annotation(a) && !DOC_NOTES.contains(&a.name.name.as_str())
            }) {
                self.error(
                    file,
                    annotation.span,
                    "annotations on a resource are not supported by the compiler yet, apart from `@authorizationName` and the documentation notes `@deprecated`, `@since`, `@unstable` and `@externalDocs`",
                );
            }
            // The resource's documentation notes, for the reference (decision 67).
            let notes: Vec<Annotation> = decl
                .item
                .annotations
                .iter()
                .filter(|a| DOC_NOTES.contains(&a.name.name.as_str()))
                .cloned()
                .collect();
            let notes = self
                .annotations(file, &notes, &[], Position::Shape("resource"))
                .notes;
            self.resource_notes
                .insert(resource.name.name.clone(), notes);
            self.declare_permissions(*decl, resource);
            if let Some(parent) = &resource.parent {
                match self.decl(&parent.name).map(|d| d.item) {
                    // Only the direct parent need be checked: a public parent
                    // has public ancestors, by this check on it.
                    Some(item) if matches!(item.decl, Decl::Resource(_)) => {
                        if item.is_internal() && !internal {
                            self.error(
                                file,
                                parent.span,
                                format!(
                                    "`{}` is internal, and `{}` is part of the external contract: a resource in an internal resource must be `internal` too",
                                    parent.name, resource.name.name
                                ),
                            );
                        }
                    }
                    _ => self.error(
                        file,
                        parent.span,
                        format!("`{}` is not a resource", parent.name),
                    ),
                }
                // Follow the chain: reaching this resource again is a cycle.
                let mut current = Some(parent.name.clone());
                let mut seen = BTreeSet::new();
                while let Some(name) = current {
                    if name == resource.name.name {
                        self.error(
                            file,
                            resource.name.span,
                            format!("`{}` is its own ancestor", resource.name.name),
                        );
                        break;
                    }
                    if !seen.insert(name.clone()) {
                        break;
                    }
                    current = match self.decl(&name).map(|d| &d.item.decl) {
                        Some(Decl::Resource(r)) => r.parent.as_ref().map(|p| p.name.clone()),
                        _ => None,
                    };
                }
            }
            self.doc(file, decl.item.doc.as_ref());
            // Identifier names are unique across the chain, since a child
            // binds every inherited one; a property belongs to its own
            // resource and only must not shadow an identifier (decision 31).
            let (inherited, _) = self.identifiers(&resource.name.name);
            let mut names = BTreeSet::new();
            for entry in &resource.entries {
                self.doc(file, entry.doc.as_ref());
                if let Some(annotation) = entry.annotations.first() {
                    self.error(
                        file,
                        annotation.span,
                        "annotations on a resource identifier or property are not supported by the compiler yet",
                    );
                }
                self.entry_keywords(file, entry);
                if !names.insert(entry.name.name.as_str()) {
                    self.error(
                        file,
                        entry.name.span,
                        format!("`{}` is declared twice", entry.name.name),
                    );
                } else if inherited.contains(&entry.name.name) {
                    let message = match entry.kind {
                        ResourceEntryKind::Id => format!(
                            "`{}` is already declared by an ancestor of `{}`",
                            entry.name.name, resource.name.name
                        ),
                        ResourceEntryKind::Property => format!(
                            "`{}` is an identifier `{}` inherits; a property cannot share its name",
                            entry.name.name, resource.name.name
                        ),
                    };
                    self.error(file, entry.name.span, message);
                }
            }
            self.representation_names(file, resource, &inherited);
            for entry in &resource.entries {
                let Some(target) = self.resolve_type(file, &entry.ty.name) else {
                    continue;
                };
                self.named_types.insert(target.clone());
                // What a public resource holds is not internal either
                // (decision 67): the external contract would name a type it
                // leaves out. An internal resource leaves with its types.
                if !internal
                    && self
                        .decl(target.name())
                        .is_some_and(|d| d.item.is_internal())
                {
                    let what = match entry.kind {
                        ResourceEntryKind::Id => "identifier",
                        ResourceEntryKind::Property => "property",
                    };
                    self.error(
                        file,
                        entry.ty.span,
                        format!(
                            "`{}` is internal, and `{}` is part of the external contract: its {what} `{}` cannot have an internal type",
                            entry.ty.name.name, resource.name.name, entry.name.name
                        ),
                    );
                }
                if entry.kind == ResourceEntryKind::Id {
                    let text = target == builtin("String")
                        || match self.decl(target.name()).map(|d| &d.item.decl) {
                            Some(Decl::Scalar(s)) => s.kind.name == "string",
                            Some(Decl::Enum(e)) => e.base.is_none(),
                            _ => false,
                        };
                    if !text {
                        self.error(
                            file,
                            entry.ty.span,
                            "a resource identifier is a string or a string enum: it is part of a URI",
                        );
                    }
                }
            }
        }
        // Each lifecycle role is held by one operation per resource.
        let mut holders: BTreeMap<(String, String), String> = BTreeMap::new();
        for decl in &decls {
            let Decl::Operation(operation) = &decl.item.decl else {
                continue;
            };
            let Some(attachment) = &operation.attachment else {
                continue;
            };
            if !decl.item.is_internal()
                && self.decl(&attachment.resource.name).is_some_and(|d| {
                    matches!(d.item.decl, Decl::Resource(_)) && d.item.is_internal()
                })
            {
                self.error(
                    decl.file,
                    attachment.span,
                    format!(
                        "`{}` is internal, and `{}` is part of the external contract: an operation bound to an internal resource must be `internal` too",
                        attachment.resource.name, operation.name.name
                    ),
                );
            }
            let role = attachment.role.name.as_str();
            if !LIFECYCLE.contains(&role) {
                continue;
            }
            let key = (attachment.resource.name.clone(), role.to_owned());
            if let Some(holder) = holders.get(&key) {
                self.error(
                    decl.file,
                    attachment.span,
                    format!(
                        "`{}` already has a `{role}` operation, `{holder}`; each lifecycle role is held by one operation",
                        attachment.resource.name
                    ),
                );
            } else {
                holders.insert(key, operation.name.name.clone());
            }
        }
    }

    /// The operations of this package attached to `resource`, with their
    /// attachments.
    fn attached(&self, resource: &str) -> Vec<(&'a Operation, &'a Attachment)> {
        self.decls
            .values()
            .filter(|decl| decl.ns == self.ns)
            .filter_map(|decl| match &decl.item.decl {
                Decl::Operation(operation) => operation
                    .attachment
                    .as_ref()
                    .filter(|a| a.resource.name == resource)
                    .map(|a| (operation, a)),
                _ => None,
            })
            .collect()
    }

    /// The body of `kind` an operation declares, if any.
    pub(super) fn body(operation: &'a Operation, kind: BodyKind) -> Option<&'a Body> {
        operation.entries.iter().find_map(|entry| match entry {
            OpEntry::Body(body) if body.kind == kind => Some(body),
            _ => None,
        })
    }

    /// The members the role template of `operation` adds to its `kind` body.
    fn template_bodies(&self, operation: &str, kind: BodyKind) -> Vec<&'a [Member]> {
        self.template_extras
            .get(&(operation.to_owned(), kind))
            .map(|(_, bodies)| bodies.iter().map(|(_, members)| *members).collect())
            .unwrap_or_default()
    }

    /// The names `members` elide, through `include`s of structures that are
    /// plain or for `resource`: what member lowering lands in the input.
    fn bound_identifiers(
        &self,
        members: &[Member],
        resource: &str,
        including: &mut Vec<String>,
        out: &mut BTreeSet<String>,
    ) {
        for member in members {
            match &member.kind {
                MemberKind::Elided { name, .. } => {
                    out.insert(name.name.clone());
                }
                MemberKind::Include(name) if !including.contains(&name.name) => {
                    if let Some(Decl::Structure(structure)) =
                        self.decl(&name.name).map(|d| &d.item.decl)
                        && structure
                            .resource
                            .as_ref()
                            .is_none_or(|r| r.name == resource)
                    {
                        including.push(name.name.clone());
                        self.bound_identifiers(&structure.members, resource, including, out);
                        including.pop();
                    }
                }
                _ => {}
            }
        }
    }

    /// The names of `resource`'s own properties that `members` write:
    /// elisions not under `@query`, through `include`s of structures for no
    /// other resource. Mirrors which bindings `bound_mutability` treats as
    /// writes.
    fn written(
        &self,
        members: &'a [Member],
        resource: &str,
        including: &mut Vec<&'a str>,
        out: &mut BTreeSet<&'a str>,
    ) {
        for member in members {
            match &member.kind {
                MemberKind::Elided { name, .. }
                    if !member.annotations.iter().any(|a| a.name.name == "query") =>
                {
                    if let Some(found) = self.resource_entry(resource, &name.name)
                        && found.own
                        && found.entry.kind == ResourceEntryKind::Property
                    {
                        out.insert(found.entry.name.name.as_str());
                    }
                }
                MemberKind::Include(name) if !including.contains(&name.name.as_str()) => {
                    if let Some(Decl::Structure(structure)) =
                        self.decl(&name.name).map(|d| &d.item.decl)
                        && structure
                            .resource
                            .as_ref()
                            .is_none_or(|r| r.name == resource)
                    {
                        including.push(&name.name);
                        self.written(&structure.members, resource, including, out);
                        including.pop();
                    }
                }
                _ => {}
            }
        }
    }

    /// Whether `members`, elided against `resource`, show one of its
    /// properties: an elision, `$*` over a readable property, an included
    /// view, or a member typed by a `for` view of it (or a list or map of
    /// one). Decision 34h's first warning counts these.
    fn shows_property(
        &self,
        members: &'a [Member],
        resource: &str,
        seen: &mut BTreeSet<&'a str>,
    ) -> bool {
        members.iter().any(|member| match &member.kind {
            MemberKind::Elided { name, .. } => self
                .resource_entry(resource, &name.name)
                .is_some_and(|found| found.own && found.entry.kind == ResourceEntryKind::Property),
            MemberKind::All(_) => self.chain(resource).first().is_some_and(|(_, r)| {
                r.entries.iter().any(|e| {
                    e.kind == ResourceEntryKind::Property
                        && !e.modifiers.iter().any(|m| m.name == "writeonly")
                })
            }),
            MemberKind::Include(name) => self.view_shows_property(&name.name, resource, seen, true),
            MemberKind::Field { ty: Some(ty), .. } => {
                self.view_shows_property(&ty.name.name, resource, seen, false)
            }
            MemberKind::Field { ty: None, .. } => false,
        })
    }

    /// Whether the type `name` is (a list or map of) a `for resource` view
    /// that shows one of its properties. An included plain structure counts
    /// too, since its members land where it is included.
    fn view_shows_property(
        &self,
        name: &'a str,
        resource: &str,
        seen: &mut BTreeSet<&'a str>,
        included: bool,
    ) -> bool {
        if !seen.insert(name) {
            return false;
        }
        match self.decl(name).map(|d| &d.item.decl) {
            Some(Decl::Structure(structure)) => match &structure.resource {
                Some(_) if view_of(structure, resource) => {
                    self.shows_property(&structure.members, resource, seen)
                }
                None if included => self.shows_property(&structure.members, resource, seen),
                _ => false,
            },
            Some(Decl::List(list)) if !included => {
                self.view_shows_property(&list.member.name, resource, seen, false)
            }
            Some(Decl::Map(map)) if !included => {
                self.view_shows_property(&map.value.name, resource, seen, false)
            }
            _ => false,
        }
    }

    /// Decisions 34a and 34h, per resource of this package: an `immutable`
    /// property something must set, a property nothing updates that is left
    /// read-write, and a resource whose outputs show none of its properties.
    pub(super) fn check_lifecycle(&mut self) {
        let decls: Vec<DeclRef<'a>> = self
            .decls
            .values()
            .filter(|decl| decl.ns == self.ns)
            .copied()
            .collect();
        for decl in decls {
            let Decl::Resource(resource) = &decl.item.decl else {
                continue;
            };
            let file = decl.file;
            let name = resource.name.name.as_str();
            let operations = self.attached(name);
            let mut created = BTreeSet::new();
            let mut updated = BTreeSet::new();
            for (operation, attachment) in &operations {
                let Some(input) = Self::body(operation, BodyKind::Input) else {
                    continue;
                };
                // The operation's own members, then the ones its template adds.
                let mut sides: Vec<&'a [Member]> = vec![&input.members];
                sides.extend(self.template_bodies(&operation.name.name, BodyKind::Input));
                match (attachment.role.name.as_str(), attachment.collection) {
                    // A custom collection action makes new instances, as
                    // Pigeon's `CreateApiKey` does (34g), so what it binds
                    // is set at creation.
                    ("creates", _) | ("on", true) => {
                        for members in &sides {
                            self.written(members, name, &mut Vec::new(), &mut created);
                        }
                    }
                    // A custom instance action's input is not checked
                    // against the keywords, but what it binds does change
                    // after creation (Leyline's `PutGraphGroupMembership`
                    // moves a graph's `groupId`), so it counts as a change.
                    ("updates", _) | ("on", false) => {
                        for members in &sides {
                            self.written(members, name, &mut Vec::new(), &mut updated);
                        }
                    }
                    ("puts", _) => {
                        let mut put = BTreeSet::new();
                        for members in &sides {
                            self.written(members, name, &mut Vec::new(), &mut put);
                        }
                        created.extend(put.iter().copied());
                        updated.extend(put);
                    }
                    _ => {}
                }
            }
            for entry in &resource.entries {
                let property = entry.name.name.as_str();
                let Some(mutability) = entry_mutability(entry) else {
                    continue;
                };
                if property.is_empty() {
                    continue;
                }
                match mutability {
                    Mutability::CreateAndRead | Mutability::Create
                        if !created.contains(property) =>
                    {
                        self.error(
                            file,
                            entry.name.span,
                            format!(
                                "`{property}` is {}, but no `creates`, `puts` or `on .. collection` input binds `${property}`: nothing could ever set it",
                                mutability_keyword(mutability)
                            ),
                        );
                    }
                    Mutability::Full | Mutability::Write if !updated.contains(property) => {
                        // A `property id` repeating an identifier's value is
                        // the identifier's spelling in views (34f). Only the
                        // name `id`: two entries may share a plain string
                        // type without being one value.
                        let repeated = resource.entries.iter().find(|id| {
                            property == "id"
                                && id.kind == ResourceEntryKind::Id
                                && id.alias.is_none()
                                && self.type_id(&id.ty.name.name).is_some()
                                && self.type_id(&id.ty.name.name)
                                    == self.type_id(&entry.ty.name.name)
                        });
                        let message = if let Some(id) = repeated
                            && !created.contains(property)
                        {
                            format!(
                                "`{property}` repeats the identifier `{0}`, which nothing writes: declare `id {0}: {1} as {property}` and remove the property, so views show the identifier as `{property}`",
                                id.name.name, id.ty.name.name
                            )
                        } else if created.contains(property) {
                            let keyword = if mutability == Mutability::Write {
                                "immutable writeonly"
                            } else {
                                "immutable"
                            };
                            format!(
                                "no `updates`, `puts` or `on` input binds `${property}`, so nothing changes it after creation: declare it `{keyword}`, or infrastructure tools will offer an update nothing implements"
                            )
                        } else if mutability == Mutability::Write {
                            format!(
                                "no `creates`, `puts`, `updates` or `on` input binds `${property}`: a `writeonly` property nothing writes is never set nor read"
                            )
                        } else {
                            format!(
                                "no `creates`, `puts`, `updates` or `on` input binds `${property}`, so the service alone sets it: declare it `readonly`"
                            )
                        };
                        self.warning(file, entry.name.span, message);
                    }
                    _ => {}
                }
            }
            let shown_by: Vec<&str> = operations
                .iter()
                .map(|(_, attachment)| attachment.role.name.as_str())
                .filter(|role| matches!(*role, "reads" | "lists" | "creates"))
                .collect();
            if shown_by.is_empty() {
                continue;
            }
            let shown = operations.iter().any(|(operation, _)| {
                Self::body(operation, BodyKind::Output).is_some_and(|output| {
                    self.shows_property(&output.members, name, &mut BTreeSet::new())
                })
            });
            if !shown {
                let mut roles: Vec<&str> = shown_by;
                roles.sort_unstable();
                roles.dedup();
                let mut roles: Vec<String> = roles.iter().map(|r| format!("`{r}`")).collect();
                let last = roles.pop().unwrap_or_default();
                let roles = if roles.is_empty() {
                    last
                } else {
                    format!("{} and {last}", roles.join(", "))
                };
                self.warning(
                    file,
                    resource.name.span,
                    format!(
                        "`{name}` has {roles} operations, but no output shows one of its properties, through a `for {name}` view or a `$` elision: a representation written as a plain structure loses `$` binding, mutability and infrastructure lowering"
                    ),
                );
            }
        }
    }

    /// Decision 34h's second warning: a structure declared without `for`
    /// that restates, by name and type, an identifier and a property of one
    /// resource of this package.
    pub(super) fn check_restated_resources(&mut self) {
        let decls: Vec<DeclRef<'a>> = self
            .decls
            .values()
            .filter(|decl| decl.ns == self.ns)
            .copied()
            .collect();
        let resources: Vec<&'a Resource> = decls
            .iter()
            .filter_map(|decl| match &decl.item.decl {
                Decl::Resource(r) => Some(r),
                _ => None,
            })
            .collect();
        for decl in &decls {
            let Decl::Structure(structure) = &decl.item.decl else {
                continue;
            };
            if structure.resource.is_some() {
                continue;
            }
            let fields: Vec<(&str, Option<ShapeId>)> = structure
                .members
                .iter()
                .filter_map(|member| match &member.kind {
                    MemberKind::Field {
                        name, ty: Some(ty), ..
                    } => Some((name.name.as_str(), self.type_id(&ty.name.name))),
                    _ => None,
                })
                .collect();
            let restates = |entry: &ResourceEntry, spelled: &str| {
                let ty = self.type_id(&entry.ty.name.name);
                ty.is_some()
                    && fields
                        .iter()
                        .any(|(name, field)| *name == spelled && *field == ty)
            };
            let found = resources.iter().find_map(|resource| {
                let id = resource.entries.iter().find(|e| {
                    e.kind == ResourceEntryKind::Id
                        && (restates(e, &e.name.name)
                            || e.alias.as_ref().is_some_and(|a| restates(e, &a.name)))
                })?;
                let property = resource
                    .entries
                    .iter()
                    .find(|e| e.kind == ResourceEntryKind::Property && restates(e, &e.name.name))?;
                Some((resource.name.name.as_str(), id, property))
            });
            if let Some((resource, id, property)) = found {
                self.warning(
                    decl.file,
                    structure.name.span,
                    format!(
                        "`{0}` restates `{resource}`'s identifier `{1}` and property `{2}`: did you mean `structure {0} for {resource}`, whose `$` entries take their types and mutability from the resource?",
                        structure.name.name, id.name.name, property.name.name
                    ),
                );
            }
        }
    }

    /// Decisions 34a, 34e and 34f: what an entry's keywords, `?` and `as`
    /// may say.
    fn entry_keywords(&mut self, file: usize, entry: &ResourceEntry) {
        match entry.kind {
            ResourceEntryKind::Id => {
                if let Some(modifier) = entry.modifiers.first() {
                    self.error(
                        file,
                        modifier.span,
                        format!(
                            "an identifier is immutable and takes no keyword; `{}` applies to a property",
                            modifier.name
                        ),
                    );
                }
                if entry.optional {
                    self.error(
                        file,
                        entry.name.span,
                        format!(
                            "an identifier is always present: `{}` cannot be optional",
                            entry.name.name
                        ),
                    );
                }
            }
            ResourceEntryKind::Property => {
                let mut given = BTreeSet::new();
                for modifier in &entry.modifiers {
                    if !given.insert(modifier.name.as_str()) {
                        self.error(
                            file,
                            modifier.span,
                            format!("`{}` is given twice", modifier.name),
                        );
                    }
                }
                if given.contains("readonly") && given.len() > 1 {
                    let other = entry
                        .modifiers
                        .iter()
                        .find(|m| m.name != "readonly")
                        .expect("two keywords");
                    self.error(
                        file,
                        other.span,
                        format!(
                            "`readonly` combines with no other keyword: the service assigns `{}`, so no client sets it once or writes it unseen",
                            entry.name.name
                        ),
                    );
                }
                if let Some(alias) = &entry.alias {
                    self.error(
                        file,
                        alias.span,
                        format!(
                            "only an identifier names its spelling in views; a view binds a property under another name with `${} as {}`",
                            entry.name.name, alias.name
                        ),
                    );
                }
            }
        }
    }

    /// Decision 34f: a representation name is unique among the entries the
    /// resource's own views can show, its own entries and its inherited
    /// identifiers. Plain name clashes are reported with the entries; this
    /// reports the clashes an identifier's `as` spelling makes.
    fn representation_names(&mut self, file: usize, resource: &Resource, inherited: &[String]) {
        let mut shown: BTreeMap<String, String> = inherited
            .iter()
            .map(|id| (id.clone(), format!("the inherited identifier `{id}`")))
            .collect();
        for entry in &resource.entries {
            let spelled = entry
                .alias
                .as_ref()
                .filter(|_| entry.kind == ResourceEntryKind::Id);
            if spelled.is_none_or(|alias| alias.name == entry.name.name) {
                let what = match entry.kind {
                    ResourceEntryKind::Id => "identifier",
                    ResourceEntryKind::Property => "property",
                };
                shown
                    .entry(entry.name.name.clone())
                    .or_insert_with(|| format!("the {what} `{}`", entry.name.name));
            }
        }
        for entry in &resource.entries {
            let Some(alias) = &entry.alias else {
                continue;
            };
            if entry.kind != ResourceEntryKind::Id || alias.name == entry.name.name {
                continue;
            }
            match shown.get(&alias.name).cloned() {
                Some(other) => self.error(
                    file,
                    alias.span,
                    format!(
                        "`{}` already names {other} in `{}`'s views; an identifier's spelling is unique among the names its resource's views show",
                        alias.name, resource.name.name
                    ),
                ),
                None => {
                    shown.insert(
                        alias.name.clone(),
                        format!("the identifier `{}`", entry.name.name),
                    );
                }
            }
        }
    }

    /// Decision 32: the role names a known verb, and fixes which identifiers
    /// the input binds and which keywords it implies.
    pub(super) fn check_role(
        &mut self,
        file: usize,
        operation: &Operation,
        attachment: &Attachment,
        input: Option<&Body>,
        modifiers: &BTreeSet<String>,
    ) {
        let role = attachment.role.name.as_str();
        if !ROLES.contains(&role) {
            self.error(
                file,
                attachment.role.span,
                format!(
                    "`{role}` is not a role; a role is one of {}",
                    ROLES.join(", ")
                ),
            );
            return;
        }
        if attachment.collection && role != "on" {
            self.error(
                file,
                attachment.span,
                format!(
                    "`collection` follows `on` only: `on {} collection`",
                    attachment.resource.name
                ),
            );
        }
        match role {
            "reads" | "lists" if modifiers.contains("idempotent") => self.error(
                file,
                operation.name.span,
                format!("`{role}` implies `readonly`; the operation is not also `idempotent`"),
            ),
            "puts" | "deletes" if modifiers.contains("readonly") => self.error(
                file,
                operation.name.span,
                format!("`{role}` implies `idempotent`; the operation is not also `readonly`"),
            ),
            // An update changes the resource, so it is not `readonly`,
            // though it implies no idempotency.
            "updates" if modifiers.contains("readonly") => self.error(
                file,
                operation.name.span,
                "`updates` changes the resource; the operation is not `readonly`",
            ),
            _ => {}
        }
        if !matches!(
            self.decl(&attachment.resource.name).map(|d| &d.item.decl),
            Some(Decl::Resource(_))
        ) {
            return;
        }
        // What the operation binds, and what its role template binds for it.
        let templated = self.template_bodies(&operation.name.name, BodyKind::Input);
        let mut bound: BTreeSet<String> = BTreeSet::new();
        for members in input
            .map(|body| body.members.as_slice())
            .into_iter()
            .chain(templated)
        {
            self.bound_identifiers(
                members,
                &attachment.resource.name,
                &mut Vec::new(),
                &mut bound,
            );
        }
        let (inherited, own) = self.identifiers(&attachment.resource.name);
        let collection = matches!(role, "creates" | "lists") || attachment.collection;
        let required: Vec<&String> = if collection {
            inherited.iter().collect()
        } else {
            inherited.iter().chain(&own).collect()
        };
        let missing: Vec<String> = required
            .iter()
            .filter(|id| !bound.contains(id.as_str()))
            .map(|id| format!("`${id}`"))
            .collect();
        if !missing.is_empty() {
            let which = if collection {
                "its parent's identifiers"
            } else {
                "every identifier"
            };
            self.error(
                file,
                attachment.span,
                format!(
                    "`{}` {role} `{}`, so its input binds {which}: add {}",
                    operation.name.name,
                    attachment.resource.name,
                    missing.join(", ")
                ),
            );
        }
        if collection {
            for id in own.iter().filter(|id| bound.contains(id.as_str())) {
                let hint = if role == "creates" {
                    "; an operation that chooses the identifier `puts`"
                } else {
                    ""
                };
                self.error(
                    file,
                    attachment.span,
                    format!(
                        "a collection operation binds only the parent's identifiers, not `${id}`{hint}"
                    ),
                );
            }
        }
    }
}
