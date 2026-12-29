use std::collections::{BTreeMap, BTreeSet};

use crucible_ir::Feature;
use crucible_ir::decimal::Decimal;
use crucible_ir::ir::{Member as IrMember, Mutability};
use serde_json::{Map as JsonMap, Value as Json};

use super::constraints::within;
use super::{
    Annotations, ConstraintInfo, EntryRef, Lowerer, MemberContext, Position, Site, TemplateBodies,
    WRITES, builtin, entry_mutability, member_differences, mutability_annotation,
    mutability_keyword, view_of,
};
use crate::ast::{
    Decl, Ident, Member, MemberKind, Resource, ResourceEntry, ResourceEntryKind, TypeRef, doc_text,
};
use crate::span::Span;

impl<'a> Lowerer<'a> {
    pub(super) fn members(
        &mut self,
        file: usize,
        members: &[Member],
        context: MemberContext<'_>,
    ) -> Vec<IrMember> {
        self.members_extended(file, members, context, None, Span::default())
    }

    /// [`members`](Self::members), then the members a role template adds
    /// (`template`: its role and bodies). A template member the operation
    /// also writes is an error at `operation`, and the operation's wins.
    pub(super) fn members_extended(
        &mut self,
        file: usize,
        members: &[Member],
        context: MemberContext<'_>,
        template: Option<(&str, TemplateBodies<'_>)>,
        operation: Span,
    ) -> Vec<IrMember> {
        let mut out = Vec::new();
        let mut including = Vec::new();
        let mut names = BTreeSet::new();
        // A shape lowered from inside a template's members gets its own
        // body: it neither sees nor clears the enclosing operation's blame.
        let outer = self.restating.take();
        self.members_into(
            file,
            members,
            context,
            None,
            &mut out,
            &mut names,
            &mut including,
        );
        if let Some((role, bodies)) = template {
            // An `include` has no name of its own to compare, so a member it
            // supplies that the operation wrote is found as a duplicate:
            // blame the operation, which restated it. A clash inside the
            // template stays at the template.
            self.restating = Some((file, operation, names.clone()));
            for (template_file, added) in bodies {
                for member in *added {
                    let written = match &member.kind {
                        MemberKind::Field { name, .. } => Some(name.name.as_str()),
                        MemberKind::Elided { name, alias, .. } => Some(
                            alias
                                .as_ref()
                                .map_or(name.name.as_str(), |a| a.name.as_str()),
                        ),
                        _ => None,
                    };
                    if let Some(written) = written
                        && names.contains(written)
                    {
                        self.error(
                            file,
                            operation,
                            format!(
                                "`{written}` comes from `template {role}`: remove it from the operation, which cannot restate it"
                            ),
                        );
                        continue;
                    }
                    let before = out.len();
                    self.members_into(
                        *template_file,
                        std::slice::from_ref(member),
                        context,
                        None,
                        &mut out,
                        &mut names,
                        &mut including,
                    );
                    for added in &out[before..] {
                        self.template_members
                            .insert(context.owner.with_member(&added.name));
                    }
                }
            }
        }
        self.restating = outer;
        let mut tokens = out.iter().filter(|member| member.idempotency_token);
        if let (Some(first), Some(second)) = (tokens.next(), tokens.next()) {
            let message = format!(
                "`{}` and `{}` are both idempotency tokens; an input has at most one",
                first.name, second.name
            );
            self.error_at(&context.owner.with_member(&second.name), &message);
        }
        out
    }

    /// `at` is where an included member is reported: the `include` that
    /// brought it in, in the file being lowered.
    #[allow(clippy::too_many_arguments)]
    fn members_into(
        &mut self,
        file: usize,
        members: &[Member],
        context: MemberContext<'_>,
        at: Option<(usize, Span)>,
        out: &mut Vec<IrMember>,
        names: &mut BTreeSet<String>,
        including: &mut Vec<String>,
    ) {
        // Decision 34d: the entries `$*` included, by name, at their index in
        // `out`; and the `$name`s written before it, which it would repeat.
        let mut star: Option<BTreeMap<String, usize>> = None;
        let mut before_star: BTreeMap<String, Span> = BTreeMap::new();
        for member in members {
            if let MemberKind::All(span) = &member.kind {
                self.expand_all(
                    file,
                    member,
                    *span,
                    context,
                    out,
                    names,
                    &mut star,
                    &before_star,
                );
                continue;
            }
            if let MemberKind::Elided {
                name,
                alias,
                optional,
            } = &member.kind
                && context.view
            {
                match &star {
                    Some(included) => {
                        if let Some(&index) = included.get(&name.name) {
                            let bare = alias.is_none()
                                && member.annotations.is_empty()
                                && member.modifiers.is_empty()
                                && member.doc.is_none();
                            if *optional && bare {
                                // Loosened for this view, where `$*` put it.
                                out[index].required = false;
                                out[index].traits.remove(&builtin("required"));
                            } else {
                                self.error(
                                    file,
                                    member.span,
                                    format!(
                                        "`${0}` is already included by `$*`; after it, only `${0}?` names it again, to make it optional in this view",
                                        name.name
                                    ),
                                );
                            }
                            continue;
                        }
                    }
                    None => {
                        before_star.entry(name.name.clone()).or_insert(member.span);
                    }
                }
            }
            if let MemberKind::Include(name) = &member.kind {
                if member.modifiers.iter().any(|m| m.name == "clearable") {
                    self.error(
                        file,
                        member.span,
                        "`clearable` marks an optional member, not an `include` directive",
                    );
                }
                if !member.annotations.is_empty() {
                    self.error(file, member.span, "`include` takes no annotations");
                }
                let Some(decl) = self.decl(&name.name) else {
                    self.error(
                        file,
                        name.span,
                        format!("unknown structure `{}`", name.name),
                    );
                    continue;
                };
                let Decl::Structure(structure) = &decl.item.decl else {
                    self.error(
                        file,
                        name.span,
                        format!(
                            "`include` copies a structure's members; `{}` is not a structure",
                            name.name
                        ),
                    );
                    continue;
                };
                if including.contains(&name.name) {
                    self.error(file, name.span, format!("`{}` includes itself", name.name));
                    continue;
                }
                including.push(name.name.clone());
                let at = at.or(Some((file, name.span)));
                // An included `for Resource` structure elides against its own
                // resource, wherever it is included; the including operation's
                // collection role does not carry over to that resource.
                let own = structure.resource.as_ref().map(|r| r.name.as_str());
                // The included view's other resources stay checked; so do the
                // including view's, when both are views of the same resource.
                let mut others: Vec<&str> = Vec::new();
                let inherited = if own.is_some() && own == context.resource {
                    context.also
                } else {
                    &[]
                };
                for other in structure
                    .also
                    .iter()
                    .map(|r| r.name.as_str())
                    .chain(inherited.iter().copied())
                {
                    if Some(other) != own && !others.contains(&other) {
                        others.push(other);
                    }
                }
                // Its members are a representation unless they land in an
                // input, where they bind what the operation takes; the
                // operation's role applies only to its own resource.
                let context = MemberContext {
                    resource: own.or(context.resource),
                    also: if own.is_some() { &others } else { context.also },
                    included: true,
                    collection: context.collection && own.is_none(),
                    role: context
                        .role
                        .filter(|_| own.is_none() || own == context.resource),
                    view: context.view || (own.is_some() && context.site != Site::Input),
                    ..context
                };
                self.members_into(
                    decl.file,
                    &structure.members,
                    context,
                    at,
                    out,
                    names,
                    including,
                );
                including.pop();
                continue;
            }
            if let Some(lowered) = self.member(file, member, context) {
                if !names.insert(lowered.name.clone()) {
                    // The first template member to repeat a name the operation
                    // wrote is the operation's to answer for; a later one
                    // repeats the template's own member.
                    let blamed = self
                        .restating
                        .as_mut()
                        .filter(|(_, _, own)| own.contains(&lowered.name))
                        .map(|(file, span, own)| {
                            own.remove(&lowered.name);
                            (*file, *span)
                        });
                    let (file, span) = blamed.unwrap_or_else(|| at.unwrap_or((file, member.span)));
                    self.error(
                        file,
                        span,
                        format!(
                            "member `{}` is declared twice in `{}`",
                            lowered.name,
                            context.owner.name()
                        ),
                    );
                    continue;
                }
                out.push(lowered);
            }
        }
    }

    /// `$*` (decision 34d): the view's own identifiers under their
    /// representation names, then every property that is not `writeonly`, in
    /// declaration order, each with the property's presence. Inherited
    /// identifiers are not included; a view that shows one names it.
    #[allow(clippy::too_many_arguments)]
    fn expand_all(
        &mut self,
        file: usize,
        member: &Member,
        span: Span,
        context: MemberContext<'_>,
        out: &mut Vec<IrMember>,
        names: &mut BTreeSet<String>,
        star: &mut Option<BTreeMap<String, usize>>,
        before_star: &BTreeMap<String, Span>,
    ) {
        if !context.view {
            let message = if context.site == Site::Input {
                "`$*` belongs in a `for` view: an input binds what the operation takes, not the resource's state"
            } else {
                "`$*` belongs in a `for` view, where it includes the resource's identifiers and readable properties"
            };
            self.error(file, span, message);
            return;
        }
        if star.is_some() {
            self.error(file, span, "`$*` appears once in a view");
            return;
        }
        if member.doc.is_some() || !member.annotations.is_empty() || !member.modifiers.is_empty() {
            self.error(
                file,
                member.span,
                "`$*` takes no documentation, annotations or modifiers: each member it includes keeps its entry's",
            );
        }
        let mut included = BTreeMap::new();
        let Some(resource) = context.resource else {
            *star = Some(included);
            return;
        };
        let Some((_, own)) = self.chain(resource).into_iter().next() else {
            *star = Some(included);
            return;
        };
        let entries = own
            .entries
            .iter()
            .filter(|e| e.kind == ResourceEntryKind::Id)
            .chain(own.entries.iter().filter(|e| {
                e.kind == ResourceEntryKind::Property
                    && !e.modifiers.iter().any(|m| m.name == "writeonly")
            }));
        for entry in entries {
            let name = &entry.name.name;
            if name.is_empty() {
                continue;
            }
            // Of several resources, `$*` shows what they all have; a member
            // they declare differently is reported by the member itself.
            if !context.also.iter().all(|other| {
                self.resource_entry(other, name)
                    .is_some_and(|found| found.own && found.entry.kind == entry.kind)
            }) {
                continue;
            }
            if let Some(&earlier) = before_star.get(name) {
                self.error(
                    file,
                    earlier,
                    format!(
                        "`${name}` is written before `$*`, which includes it: remove it, or loosen it with `${name}?` after `$*`"
                    ),
                );
                continue;
            }
            let synthetic = Member {
                doc: None,
                annotations: Vec::new(),
                modifiers: Vec::new(),
                kind: MemberKind::Elided {
                    name: Ident {
                        name: name.clone(),
                        span,
                    },
                    alias: None,
                    optional: false,
                },
                span,
            };
            let Some(lowered) = self.member(file, &synthetic, context) else {
                continue;
            };
            if !names.insert(lowered.name.clone()) {
                self.error(
                    file,
                    span,
                    format!(
                        "`$*` includes `{}`, which `{}` already declares",
                        lowered.name,
                        context.owner.name()
                    ),
                );
                continue;
            }
            included.insert(name.clone(), out.len());
            out.push(lowered);
        }
        *star = Some(included);
    }

    /// The `for resource` view a member type is, or the items or values of,
    /// if any.
    fn nested_view(&self, name: &str, resource: &str, depth: usize) -> Option<String> {
        // Lists of lists end; a cycle of collections is reported elsewhere.
        if depth > 8 {
            return None;
        }
        match self.decl(name).map(|d| &d.item.decl) {
            Some(Decl::Structure(structure)) if view_of(structure, resource) => {
                Some(name.to_owned())
            }
            Some(Decl::List(list)) => self.nested_view(&list.member.name, resource, depth + 1),
            Some(Decl::Map(map)) => self.nested_view(&map.value.name, resource, depth + 1),
            _ => None,
        }
    }

    /// `resource` and its ancestors, nearest first, with their files; a
    /// cycle (reported by `check_resources`) ends the chain.
    pub(super) fn chain(&self, resource: &str) -> Vec<(usize, &'a Resource)> {
        let mut out = Vec::new();
        let mut current = Some(resource.to_owned());
        let mut seen = BTreeSet::new();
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
            out.push((decl.file, r));
            current = r.parent.as_ref().map(|parent| parent.name.clone());
        }
        out
    }

    /// What `$name` names in `resource`: one of its own identifiers or
    /// properties, or an identifier it inherits. An ancestor's properties
    /// are not inherited (decision 31): a child is addressed by its
    /// parents' identifiers, not described by their state.
    pub(super) fn resource_entry(&self, resource: &str, name: &str) -> Option<EntryRef<'a>> {
        self.chain(resource)
            .into_iter()
            .enumerate()
            .find_map(|(depth, (file, r))| {
                r.entries
                    .iter()
                    .find(|entry| {
                        entry.name.name == name
                            && (depth == 0 || entry.kind == ResourceEntryKind::Id)
                    })
                    .map(|entry| EntryRef {
                        file,
                        entry,
                        own: depth == 0,
                    })
            })
    }

    /// The ancestor of `resource` that declares a property `name`, which
    /// `resource` does not inherit: for the diagnostic of a `$name` that
    /// expects it to.
    fn ancestor_property(&self, resource: &str, name: &str) -> Option<String> {
        self.chain(resource).into_iter().skip(1).find_map(|(_, r)| {
            r.entries
                .iter()
                .any(|e| e.kind == ResourceEntryKind::Property && e.name.name == name)
                .then(|| r.name.name.clone())
        })
    }

    /// Decision 34a for a member that binds a resource entry: the checks of
    /// a write against the property's keyword, and the mutability the member
    /// carries. Views, outputs and the inputs of `creates`, `puts` and
    /// `updates` carry the property's value, and so its mutability; a filter
    /// (`@query`, or another role's input) carries none, since the
    /// infrastructure generators hide every shape holding a write-only
    /// member. An identifier is not a property and carries none.
    fn bound_mutability(
        &mut self,
        file: usize,
        member: &Member,
        name: &str,
        entry: &ResourceEntry,
        annotations: &Annotations,
        context: MemberContext<'_>,
    ) -> Option<Mutability> {
        let Some(declared) = entry_mutability(entry) else {
            return annotations.mutability;
        };
        let property = &entry.name.name;
        let representation = context.view || context.site == Site::Output;
        let role = context
            .role
            .filter(|role| context.site == Site::Input && WRITES.contains(role));
        let write = role.filter(|_| annotations.query.is_none());
        // A custom collection action creates (34g): what it binds carries
        // the property's value, though its input is not checked.
        let creates_unchecked = context.site == Site::Input
            && context.role == Some("on")
            && context.collection
            && annotations.query.is_none();
        if representation && declared.write_only() {
            self.error(
                file,
                member.span,
                format!(
                    "`{property}` is {}: a view or an output never returns it",
                    mutability_keyword(declared)
                ),
            );
        }
        match (write, declared) {
            (
                Some("updates"),
                Mutability::Read | Mutability::CreateAndRead | Mutability::Create,
            ) => {
                self.error(
                    file,
                    member.span,
                    format!(
                        "an `updates` input cannot bind `{property}`, which is {}: {}",
                        mutability_keyword(declared),
                        if declared == Mutability::Read {
                            "the service assigns it"
                        } else {
                            "it is set by `creates` or `puts` and fixed afterwards"
                        }
                    ),
                );
            }
            (Some(role @ ("creates" | "puts")), Mutability::Read) => {
                self.error(
                    file,
                    member.span,
                    format!(
                        "a `{role}` input cannot bind `{property}`, which is `readonly`: the service assigns it"
                    ),
                );
            }
            _ => {}
        }
        if let Some(explicit) = annotations.mutability
            && explicit != declared
        {
            let at = member
                .annotations
                .iter()
                .find(|a| a.name.name == "mutability")
                .map_or(member.span, |a| a.span);
            self.error(
                file,
                at,
                format!(
                    "`@mutability({})` disagrees with `{property}`, which is {} (`{}`): `{name}` takes its mutability from the property",
                    mutability_annotation(explicit),
                    mutability_keyword(declared),
                    mutability_annotation(declared)
                ),
            );
        }
        if representation || write.is_some() || creates_unchecked {
            Some(declared)
        } else {
            annotations.mutability
        }
    }

    /// The other resources of a `for A, B` view, checked: each is a resource,
    /// named once and not the first. Names that fail are reported and left out.
    pub(super) fn view_siblings<'s>(
        &mut self,
        file: usize,
        structure: &'s crate::ast::Structure,
        first: &str,
    ) -> Vec<&'s str> {
        let mut out: Vec<&str> = Vec::new();
        for resource in &structure.also {
            let name = resource.name.as_str();
            if !matches!(
                self.decl(name).map(|d| &d.item.decl),
                Some(Decl::Resource(_))
            ) {
                self.error(file, resource.span, format!("`{name}` is not a resource"));
            } else if name == first || out.contains(&name) {
                self.error(
                    file,
                    resource.span,
                    format!("`{name}` is named twice in the view's `for`"),
                );
            } else {
                out.push(name);
            }
        }
        out
    }

    /// A member of a view, lowered against its resource; in a `for A, B` view
    /// also against each other resource, which must give the same member.
    fn member(
        &mut self,
        file: usize,
        member: &Member,
        context: MemberContext<'_>,
    ) -> Option<IrMember> {
        let lowered = self.member_of(file, member, context)?;
        if context.also.is_empty() || !matches!(member.kind, MemberKind::Elided { .. }) {
            return Some(lowered);
        }
        let first = context.resource.unwrap_or_default();
        for other in context.also {
            let before = self.diagnostics.len();
            let sibling = MemberContext {
                resource: Some(other),
                also: &[],
                ..context
            };
            let twin = self.member_of(file, member, sibling);
            // What was wrong with the member itself was said for the first
            // resource; say it once.
            let known: Vec<_> = self.diagnostics[..before].to_vec();
            let added: Vec<_> = self.diagnostics.split_off(before);
            self.diagnostics
                .extend(added.into_iter().filter(|new| !known.contains(new)));
            let Some(twin) = twin else { continue };
            let differing = member_differences(&lowered, &twin);
            if differing.is_empty() {
                continue;
            }
            let message = format!(
                "`{}` is not the same member of `{first}` and `{other}` ({}): a view of several resources shows only what each declares identically",
                lowered.name,
                differing.join(", ")
            );
            // A view lowered for itself and again where it is included says
            // the same thing at the same place.
            let said = self.diagnostics.iter().any(|item| {
                item.file == Some(file)
                    && item.diagnostic.span == member.span
                    && item.diagnostic.message == message
            });
            if !said {
                self.error(file, member.span, message);
            }
        }
        Some(lowered)
    }

    fn member_of(
        &mut self,
        file: usize,
        member: &Member,
        context: MemberContext<'_>,
    ) -> Option<IrMember> {
        let mut bound: Option<EntryRef<'a>> = None;
        let (name, name_span, ty, ty_file, required, default, doc) = match &member.kind {
            MemberKind::Include(_) | MemberKind::All(_) => return None,
            MemberKind::Elided {
                name,
                alias,
                optional,
            } => {
                let Some(resource) = context.resource else {
                    self.error(
                        file,
                        name.span,
                        format!("`${}` names a resource member, but there is no resource here: use it in an operation attached to a resource or a structure declared `for Resource`", name.name),
                    );
                    return None;
                };
                let Some(found) = self.resource_entry(resource, &name.name) else {
                    let message = match self.ancestor_property(resource, &name.name) {
                        Some(ancestor) => format!(
                            "resource `{resource}` has no identifier or property `{0}`: `{0}` is a property of its ancestor `{ancestor}`, and a child inherits only its ancestors' identifiers",
                            name.name
                        ),
                        None => format!(
                            "resource `{resource}` has no identifier or property `{}`",
                            name.name
                        ),
                    };
                    self.error(file, name.span, message);
                    return None;
                };
                let entry = found.entry;
                bound = Some(found);
                // Views and outputs are the resource's representations: an own
                // identifier takes its spelling there (34f), and a property its
                // declared presence (34e). An input binds by entry name, and
                // asks for what the operation needs.
                let representation = context.view || context.site == Site::Output;
                let spelled = entry
                    .alias
                    .as_ref()
                    .filter(|_| representation && found.own && entry.kind == ResourceEntryKind::Id);
                let (member_name, member_span) = match (alias, spelled) {
                    (Some(alias), _) => (alias.name.clone(), alias.span),
                    (None, Some(spelled)) => (spelled.name.clone(), name.span),
                    (None, None) => (name.name.clone(), name.span),
                };
                let doc = member.doc.as_ref().or(entry.doc.as_ref());
                (
                    member_name,
                    member_span,
                    Some(&entry.ty),
                    found.file,
                    !(*optional || representation && entry.optional),
                    None,
                    doc,
                )
            }
            MemberKind::Field {
                name,
                optional,
                ty,
                default,
            } => {
                if *optional && default.is_some() {
                    self.error(
                        file,
                        name.span,
                        "a member is optional (`?`) or has a default (`= value`), not both",
                    );
                }
                if ty.is_none() && !context.union {
                    self.error(
                        file,
                        name.span,
                        format!("member `{}` needs a type", name.name),
                    );
                    return None;
                }
                (
                    name.name.clone(),
                    name.span,
                    ty.as_ref(),
                    file,
                    !optional && default.is_none(),
                    default.as_ref(),
                    member.doc.as_ref(),
                )
            }
        };
        let required = required && !context.union;
        let mut annotations = self.annotations(
            file,
            &member.annotations,
            &member.modifiers,
            Position::Member,
        );
        let mutability = match bound {
            Some(found) => {
                self.bound_mutability(file, member, &name, found.entry, &annotations, context)
            }
            None => annotations.mutability,
        };
        let target = match ty {
            Some(ty) => self.resolve_type(ty_file, &ty.name)?,
            None => builtin("Unit"),
        };
        self.visit(&target);
        let own = match ty {
            Some(TypeRef { constraints, .. }) => self.constraint_block(ty_file, constraints),
            None => ConstraintInfo::default(),
        };
        let on = self.on_shape(&target);
        self.check_constraints(ty_file, ty.map_or(&[][..], |ty| &ty.constraints), on, true);
        self.check_member_bindings(
            file,
            member,
            &name,
            name_span,
            required,
            &target,
            &annotations,
            context,
        );
        let mut traits = std::mem::take(&mut annotations.traits);
        traits.extend(own.traits);
        if name.contains('-') {
            self.error(
                file,
                name_span,
                format!("a member name is an identifier: `{name}` cannot contain `-`"),
            );
        }
        // Decision 33: a member binds a resource entry only by elision. The
        // hint is only for a member that `$name` could replace: one of the
        // entry's type, and not an identifier a collection operation may not
        // bind (decision 32), where `$name` would be an error.
        if matches!(member.kind, MemberKind::Field { .. })
            && let Some(resource) = context.resource
            && let Some(found) = self.resource_entry(resource, &name)
            && self.type_id(&found.entry.ty.name.name).as_ref() == Some(&target)
            && !(context.collection && self.identifiers(resource).1.contains(&name))
        {
            self.warning(
                file,
                name_span,
                format!(
                    "`{name}` is a plain member and does not bind `{resource}`'s `{name}`; did you mean `${name}`?"
                ),
            );
        }
        // Decision 34a checks a write property by property: a view nested in
        // a writing input binds nothing, and its keywords go unchecked.
        if context.site == Site::Input
            && context
                .role
                .is_some_and(|role| WRITES.contains(&role) || role == "on")
            && let Some(resource) = context.resource
            && let MemberKind::Field { ty: Some(ty), .. } = &member.kind
            && let Some(view) = self.nested_view(&ty.name.name, resource, 0)
        {
            self.warning(
                file,
                name_span,
                format!(
                    "`{name}` is typed by `{view}`, a view of `{resource}`: an input binds the properties it writes with `$name`, so their keywords are checked; a nested view's are not, and it counts as no binding"
                ),
            );
        }
        let mut internal = false;
        let mut sensitive = false;
        let mut clearable = false;
        for modifier in &member.modifiers {
            match modifier.name.as_str() {
                "internal" => internal = true,
                "sensitive" => sensitive = true,
                "clearable" => clearable = true,
                other => self.error(
                    file,
                    modifier.span,
                    format!("`{other}` does not apply to a member; `internal`, `sensitive` and `clearable` do"),
                ),
            }
        }
        if clearable {
            if context.union {
                self.error(
                    file,
                    member.span,
                    "`clearable` does not apply to a union arm",
                );
            } else if context.site != Site::Input {
                self.misplaced(
                    file,
                    member.span,
                    match context.site {
                        Site::Output => "`clearable` does not apply to an output member",
                        Site::Error => "`clearable` does not apply to an error member",
                        _ => "`clearable` applies only to an operation input member",
                    }
                    .to_owned(),
                    context,
                );
            }
            if default.is_some() {
                self.error(
                    file,
                    member.span,
                    "`clearable` does not apply to a defaulted member",
                );
            } else if required {
                self.error(
                    file,
                    member.span,
                    "`clearable` requires an optional (`?`) member",
                );
            }
            if annotations.token {
                self.error(
                    file,
                    member.span,
                    "`clearable` does not apply to an `@token` member",
                );
            }
            for (binding, bound) in [
                ("header", annotations.header.is_some()),
                ("query", annotations.query.is_some()),
                ("path", context.labels.contains(&name)),
            ] {
                if bound {
                    self.error(
                        file,
                        member.span,
                        format!("`clearable` does not apply to a {binding} member"),
                    );
                }
            }
            self.require(
                &context.owner.with_member(&name),
                Feature::Clearable,
                builtin("clearable"),
            );
        }
        if internal {
            traits.insert(builtin("internal"), Json::Object(JsonMap::new()));
        }
        if sensitive {
            traits.insert(builtin("sensitive"), Json::Object(JsonMap::new()));
        }
        if let Some(query) = &annotations.query {
            let parameter = query.clone().unwrap_or_else(|| name.clone());
            traits.insert(builtin("httpQuery"), Json::String(parameter));
        }
        if let Some(header) = &annotations.header {
            traits.insert(builtin("httpHeader"), Json::String(header.clone()));
        }
        if annotations.payload {
            traits.insert(builtin("httpPayload"), Json::Object(JsonMap::new()));
        }
        if annotations.token {
            traits.insert(builtin("idempotencyToken"), Json::Object(JsonMap::new()));
        }
        if context.labels.contains(&name) {
            let explicit =
                annotations.query.is_some() || annotations.header.is_some() || annotations.payload;
            if explicit {
                self.error(
                    file,
                    name_span,
                    format!("`{name}` binds the URI label {{{name}}} by name; it cannot also be a query parameter, header or payload"),
                );
            }
            traits.insert(builtin("httpLabel"), Json::Object(JsonMap::new()));
        }
        if required {
            traits.insert(builtin("required"), Json::Object(JsonMap::new()));
        }
        // A doc borrowed from the resource entry is checked with the entry.
        self.doc(file, member.doc.as_ref());
        let docs = doc_text(doc);
        if let Some(docs) = &docs {
            traits.insert(builtin("documentation"), Json::String(docs.clone()));
        }
        // A member's constraint replaces its type's. One that
        // loosens it accepts what the type refuses, which is usually a
        // mistake (a dropped bound), so it is a warning, not an error: the
        // weather model loosens a name on purpose to exercise output checks.
        let mut constraints = self.constraints_of(&target);
        if let (Some(own_length), Some(length)) = (&own.constraints.length, &constraints.length)
            && !within(
                own_length.min,
                own_length.max,
                length.min,
                length.max,
                |a, b| a.cmp(b),
            )
        {
            self.warning(
                file,
                name_span,
                format!("`{name}`'s `length` loosens its type's, which it replaces; give both bounds to keep the type's"),
            );
        }
        if let (Some(own_range), Some(range)) = (&own.constraints.range, &constraints.range)
            && !within(
                own_range.min.as_ref().and_then(Decimal::parse),
                own_range.max.as_ref().and_then(Decimal::parse),
                range.min.as_ref().and_then(Decimal::parse),
                range.max.as_ref().and_then(Decimal::parse),
                Decimal::cmp,
            )
        {
            self.warning(
                file,
                name_span,
                format!("`{name}`'s `range` loosens its type's, which it replaces; give both bounds to keep the type's"),
            );
        }
        if own.constraints.length.is_some() {
            constraints.length = own.constraints.length;
        }
        if own.constraints.range.is_some() {
            constraints.range = own.constraints.range;
        }
        if own.constraints.pattern.is_some() {
            constraints.pattern = own.constraints.pattern;
        }
        constraints.unique_items |= own.constraints.unique_items;
        let default =
            default.map(|value| self.default_value(file, name_span, value, &target, &constraints));
        if let Some(default) = &default {
            traits.insert(builtin("default"), default.clone());
        }
        if own.media_type.is_some() {
            self.error(
                file,
                name_span,
                "`mediaType` belongs on a blob or string shape, not a member",
            );
        }
        let wire_timestamp_format = own
            .format
            .or_else(|| self.explicit_format(&target))
            .unwrap_or_else(|| {
                self.protocol.member_timestamp_format(
                    &traits,
                    self.http_inputs.contains(context.owner),
                    self.http_outputs.contains(context.owner),
                )
            });
        self.locate(context.owner.with_member(&name), file, member.span);
        if let (Some(found), Some(resource)) = (bound, context.resource) {
            self.carry(context.owner, &name, resource, found.entry);
        }
        Some(IrMember {
            clearable,
            internal,
            sensitive,
            name: name.clone(),
            target,
            required,
            wire_default: default.clone(),
            default,
            idempotency_token: annotations.token,
            mutability,
            constraints,
            timestamp_format: own.format,
            wire_timestamp_format,
            docs,
            notes: annotations.notes,
            traits,
        })
    }
}
