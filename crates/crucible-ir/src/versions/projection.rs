//! Each older release as the current model sees it (docs/api-versions-clients.md,
//! 5b; decisions 68-75 in docs/idl/decisions.md):
//!
//! ```text
//! projected(current) = current
//! projected(r_i)     = undo(migration r_i -> r_i+1, projected(r_i+1), frozen r_i)
//! ```
//!
//! [`undo`] turns the newer projection into the older one and takes from the
//! frozen release only what a step says the older release had, so additive
//! changes reach every release (decision 51) except inside a structure a
//! later step reshapes or an operation it removes (decision 74). What
//! lowering derived from shapes and operations is computed again on the
//! result (decision 73). Checking a projection against its frozen release,
//! and refusing the names a projection would reuse (decisions 68-70), is the
//! compiler's: it has the steps' spans.

use std::collections::{BTreeMap, BTreeSet};

use crate::ir::{
    ApiVersion, Bindings, ErrorInfo, Hook, Mode, Operation, ResourcePermissions, Service, Shape,
    VersionStep,
};
use crate::{Diagnostics, ShapeId};

mod finish;
mod rename;
mod restore;

/// One older release, projected.
#[derive(Debug, Clone)]
pub struct Projection {
    /// The release's name, which is its projection's `version`.
    pub name: String,
    /// The current model as seen at the release.
    pub service: Service,
    /// The examples the projection left out because they do not hold at
    /// the release, each against its operation. Not an error: the release
    /// loses an example, never a definition; the compiler reports each one
    /// as a warning at the example.
    pub warnings: Diagnostics,
    /// What undo restored from the frozen release, as
    /// [`ApiVersion::restored`] records it.
    pub restored: Vec<ShapeId>,
}

/// Every older release of `service`, the current model, oldest first, as
/// [`undo`] builds them newest first: the first from `service`, each next
/// from the one after it. Every projection passes
/// [`crate::validate::service`]. `Err` holds every problem of every
/// release: a step whose subject the newer projection no longer has, a
/// definition neither model has, an older requirement with no current
/// permission, and every problem the IR's own checks find in a projection.
pub fn projections(service: &Service) -> Result<Vec<Projection>, Diagnostics> {
    project_chain(service, &service.versions)
}

/// Reconciles reason designations on the served projections of a checked chain.
///
/// `versions` is the checked chain in oldest-first order, as `Service::versions`
/// stores it. The compiler checks each `ApiVersion::service` with source-owned
/// diagnostics first. This shared chain analysis then follows the current role
/// through every undo and rename, including across scalar intermediate releases.
/// Reconcile the reason member on matching error definitions. A historical
/// selective rule keeps the reason member the frozen release used.
pub fn reconcile_error_reason_projections(
    current: &Service,
    versions: &mut [ApiVersion],
) -> Result<(), Diagnostics> {
    let canonical = project_chain(current, versions)?;
    for (version, projection) in versions.iter_mut().zip(canonical) {
        for (id, shape) in &projection.service.shapes {
            let Shape::Structure(shape) = shape else {
                continue;
            };
            let Some(reason) = &shape.error else { continue };
            if let Some(Shape::Structure(stored)) = version.service.shapes.get_mut(id)
                && let Some(error) = &mut stored.error
            {
                error.reason_member.clone_from(&reason.reason_member);
            }
        }
    }
    Ok(())
}

fn project_chain(
    service: &Service,
    versions: &[ApiVersion],
) -> Result<Vec<Projection>, Diagnostics> {
    let mut errors = Diagnostics::default();
    let mut out: Vec<Projection> = Vec::with_capacity(versions.len());
    // A scalar intermediate release hides its role in public IR, but must
    // not erase the current designation before an older enum is restored.
    let mut canonical = None;
    for version in versions.iter().rev() {
        let newer = canonical.as_ref().unwrap_or(service);
        let mut warnings = Diagnostics::default();
        let (mut projected, restored) =
            undo_retaining_reason_roles(newer, version, &mut errors, &mut warnings);
        canonical = Some(projected.clone());
        reconcile_reason_roles(&mut projected);
        let mut problems = Diagnostics::default();
        crate::validate::service(&projected, &mut problems);
        for problem in problems.iter() {
            errors.push(
                &problem.shape,
                format!(
                    "release \"{}\" as the current model sees it: {}",
                    version.name, problem.message
                ),
            );
        }
        out.push(Projection {
            name: version.name.clone(),
            service: projected,
            warnings,
            restored,
        });
    }
    out.reverse();
    if errors.is_empty() {
        Ok(out)
    } else {
        Err(errors)
    }
}

/// The release `version` as `newer` sees it: `newer` with the steps of the
/// migration from `version` to it undone, taking from `version.release`, the
/// frozen release, only what each step says the release had. `newer` is the
/// projection of the release after `version`, or the current model.
///
/// Steps compose; they do not run in order (decision 72). Each step names
/// what it changed as the newer model has it, so the whole definitions are
/// restored first (`remove operation`, `reshape`), then each member's
/// definition (`retype`), its requiredness (`require`) and its name
/// (`rename`); `add` and `move` change nothing the others read. A step on a
/// member of a structure restored whole is part of that definition already.
///
/// A restored definition keeps the projection's targets: each member
/// target resolves in the newer model when that id is there and is copied
/// from the frozen release when it is not, recursively. Operations the
/// release had keep its authentication; one added since keeps the newer
/// model's (decision 73). A problem goes to `errors` and the step is
/// skipped, so one run reports them all; an example that does not hold at
/// the release is left out and goes to `warnings`.
pub fn undo(
    newer: &Service,
    version: &ApiVersion,
    errors: &mut Diagnostics,
    warnings: &mut Diagnostics,
) -> Service {
    undo_restoring(newer, version, errors, warnings).0
}

/// [`undo`], with what it restored from the frozen release: the ids
/// [`ApiVersion::restored`] records, sorted. The reference dates and
/// documents each as the release had it (decision 79).
pub fn undo_restoring(
    newer: &Service,
    version: &ApiVersion,
    errors: &mut Diagnostics,
    warnings: &mut Diagnostics,
) -> (Service, Vec<ShapeId>) {
    let (mut projected, restored) = undo_retaining_reason_roles(newer, version, errors, warnings);
    reconcile_reason_roles(&mut projected);
    (projected, restored)
}

fn reconcile_reason_roles(service: &mut Service) {
    let invalid: Vec<_> = service
        .shapes
        .iter()
        .filter_map(|(id, shape)| {
            let Shape::Structure(shape) = shape else {
                return None;
            };
            let member = shape.error.as_ref()?.reason_member.as_deref()?;
            let valid = shape.member(member).is_some_and(|member| {
                matches!(service.shape(&member.target), Some(Shape::Enum(_)))
            });
            (!valid).then_some(id.clone())
        })
        .collect();
    for id in invalid {
        if let Some(Shape::Structure(shape)) = service.shapes.get_mut(&id)
            && let Some(error) = &mut shape.error
        {
            error.reason_member = None;
        }
    }
    crate::validate::reconcile_retryable_reasons(service);
}

// Keep the current role through retypes and let the existing rename logic
// map its identity. Only the externally returned projection clears invalid roles.
fn undo_retaining_reason_roles(
    newer: &Service,
    version: &ApiVersion,
    errors: &mut Diagnostics,
    warnings: &mut Diagnostics,
) -> (Service, Vec<ShapeId>) {
    let frozen: &Service = &version.release;
    let mut undo = Undo {
        frozen,
        frozen_operations: frozen
            .operations
            .iter()
            .map(|op| (op.id.clone(), op))
            .collect(),
        release: &version.name,
        out: without_versions(newer),
        restored: BTreeSet::new(),
        restored_members: BTreeSet::new(),
        changed: BTreeSet::new(),
        changed_operations: BTreeSet::new(),
        operations: BTreeSet::new(),
        reshaped: BTreeSet::new(),
        errors,
    };
    // Explicit exports are part of the release's public model even after
    // the current manifest drops them. Restore missing definitions through
    // the same closure machinery as other frozen shapes before undoing steps.
    for root in &frozen.export_roots {
        undo.out.export_roots.push(root.clone());
        undo.resolve(root);
    }
    undo.out.export_roots.sort();
    undo.out.export_roots.dedup();
    let steps = &version.steps;
    // Whole definitions first: what the other steps name inside them is
    // the frozen definition's already.
    for step in steps {
        match step {
            VersionStep::Hooked {
                hook: Hook::RemoveOperation { operation },
                ..
            } => undo.restore_operation(operation),
            VersionStep::Hooked {
                hook: Hook::Reshape { old, new, .. },
                ..
            } => undo.restore_shape(old, new),
            _ => {}
        }
    }
    for step in steps {
        match step {
            VersionStep::AddEnumValue {
                new,
                value,
                downgrade,
                ..
            } => undo.remove_value(new, value, downgrade),
            VersionStep::AddError {
                operation, error, ..
            } => undo.remove_error(operation, error),
            VersionStep::Move {
                operation,
                old_method,
                old_uri,
                ..
            } => undo.restore_route(operation, old_method, old_uri),
            _ => {}
        }
    }
    for step in steps {
        if let VersionStep::Hooked {
            hook:
                Hook::Retype {
                    old,
                    new,
                    member,
                    from,
                    ..
                },
            ..
        } = step
        {
            undo.restore_member(old, new, member, older_name(member, from));
        }
    }
    for step in steps {
        match step {
            VersionStep::Require {
                old,
                new,
                member,
                from,
                ..
            }
            | VersionStep::Hooked {
                hook:
                    Hook::Require {
                        old,
                        new,
                        member,
                        from,
                    },
                ..
            } => undo.restore_requiredness(old, new, member, older_name(member, from)),
            _ => {}
        }
    }
    for step in steps {
        if let VersionStep::Rename {
            old, new, from, to, ..
        } = step
        {
            undo.rename(old, new, from, to);
        }
    }
    restore_retry_classification(&mut undo.out, frozen);
    undo.finish(newer, warnings)
}

fn restore_retry_classification(projected: &mut Service, frozen: &Service) {
    for (id, shape) in &mut projected.shapes {
        let Shape::Structure(shape) = shape else {
            continue;
        };
        let Some(info) = &mut shape.error else {
            continue;
        };
        let Some(Shape::Structure(old)) = frozen.shape(id) else {
            continue;
        };
        let Some(old) = &old.error else { continue };
        if info.retryable_reasons.is_some() || old.retryable_reasons.is_some() {
            // Retry classification affects SDK behavior on this release. In
            // particular, a newer selective rule must not replace an older
            // blanket rule or make a previously permanent failure retry.
            info.retryable = old.retryable;
            info.retryable_reasons.clone_from(&old.retryable_reasons);
            if old.retryable_reasons.is_some() {
                info.reason_member.clone_from(&old.reason_member);
            }
        }
    }
}

/// A member's name in the older release: `from` when the migration renamed
/// it, else the name it has now.
fn older_name<'a>(member: &'a str, from: &'a str) -> &'a str {
    if from.is_empty() { member } else { from }
}

/// A copy of `service` without its older releases: a projection carries no
/// versions of its own, and the current model's are not worth cloning.
fn without_versions(service: &Service) -> Service {
    Service {
        internal: service.internal,
        recursive_groups: service.recursive_groups.clone(),
        protocol: service.protocol,
        errors: service.errors.clone(),
        protocol_settings: service.protocol_settings.clone(),
        requirements: service.requirements.clone(),
        id: service.id.clone(),
        version: service.version.clone(),
        title: service.title.clone(),
        error_docs_base: service.error_docs_base.clone(),
        version_header: service.version_header.clone(),
        unversioned: service.unversioned,
        docs: service.docs.clone(),
        notes: service.notes.clone(),
        auth: service.auth.clone(),
        auth_schemes: service.auth_schemes.clone(),
        operations: service.operations.clone(),
        channels: service.channels.clone(),
        resources: service.resources.clone(),
        resource_roots: service.resource_roots.clone(),
        export_roots: service.export_roots.clone(),
        resource_references: service.resource_references.clone(),
        shapes: service.shapes.clone(),
        traits: service.traits.clone(),
        versions: Vec::new(),
        api_version: service.api_version.clone(),
        internal_traits: service.internal_traits.clone(),
        permissions: service.permissions.clone(),
        permission_types: service.permission_types.clone(),
        roles: service.roles.clone(),
        role_scopes: service.role_scopes.clone(),
        role_settings: service.role_settings.clone(),
        not_found: service.not_found.clone(),
        exceptions: service.exceptions.clone(),
        doc_links: service.doc_links.clone(),
        doc_link_operations: service.doc_link_operations.clone(),
    }
}

struct Undo<'a> {
    frozen: &'a Service,
    /// The release's operations, by id.
    frozen_operations: BTreeMap<ShapeId, &'a Operation>,
    release: &'a str,
    /// The projection being built: a copy of the newer model, then undone.
    out: Service,
    /// Shapes and operations whose definition is the frozen release's.
    restored: BTreeSet<ShapeId>,
    /// Members a `retype` restored whole, as the projection names them.
    restored_members: BTreeSet<ShapeId>,
    /// Shapes whose definition undo changed: an operation that reaches one
    /// takes the release's examples.
    changed: BTreeSet<ShapeId>,
    /// Operations whose own facts undo changed: their errors or route.
    changed_operations: BTreeSet<ShapeId>,
    /// The operations `remove operation` restored.
    operations: BTreeSet<ShapeId>,
    /// The newer ids of definitions a reshape restored under another id.
    reshaped: BTreeSet<ShapeId>,
    errors: &'a mut Diagnostics,
}

impl Undo<'_> {
    fn problem(&mut self, id: &ShapeId, message: String) {
        self.errors.push(
            id,
            format!(
                "release \"{}\" cannot be projected: {message}",
                self.release
            ),
        );
    }

    /// Whether a step on `shape` is part of a definition restored whole:
    /// one restored under `shape`, or a reshape's under its older id, which
    /// the newer model's steps name by its newer one.
    fn whole(&self, shape: &ShapeId) -> bool {
        self.restored.contains(shape) || self.reshaped.contains(shape)
    }
}

/// Whether `operation` reaches a shape `hit` accepts.
fn reaches(
    shapes: &BTreeMap<ShapeId, Shape>,
    operation: &Operation,
    hit: impl Fn(&ShapeId) -> bool,
) -> bool {
    let mut seen = BTreeSet::new();
    let mut pending: Vec<&ShapeId> = operation
        .input
        .iter()
        .chain(&operation.output)
        .chain(&operation.errors)
        .collect();
    while let Some(id) = pending.pop() {
        if hit(id) {
            return true;
        }
        if seen.insert(id)
            && let Some(shape) = shapes.get(id)
        {
            for member in shape.members() {
                pending.push(&member.target);
            }
        }
    }
    false
}

/// Puts `id` into `list` where the release's `order` has it: before the
/// first operation the release lists after it. Nothing when it is there, or
/// the release does not list it.
fn insert_in_order(list: &mut Vec<ShapeId>, order: &[ShapeId], id: &ShapeId) {
    let Some(at) = order.iter().position(|other| other == id) else {
        return;
    };
    if list.contains(id) {
        return;
    }
    let later: BTreeSet<&ShapeId> = order[at + 1..].iter().collect();
    let index = list
        .iter()
        .position(|other| later.contains(other))
        .unwrap_or(list.len());
    list.insert(index, id.clone());
}

fn members_mut(shape: &mut Shape) -> Vec<&mut crate::ir::Member> {
    match shape {
        Shape::Structure(s) | Shape::Union(s) => s.members.iter_mut().collect(),
        Shape::List(list) => vec![&mut list.member],
        Shape::Map(map) => vec![&mut map.key, &mut map.value],
        _ => Vec::new(),
    }
}

fn lifecycle_mut(lifecycle: &mut crate::ir::ResourceLifecycle) -> [&mut Option<ShapeId>; 6] {
    [
        &mut lifecycle.create,
        &mut lifecycle.put,
        &mut lifecycle.read,
        &mut lifecycle.update,
        &mut lifecycle.delete,
        &mut lifecycle.list,
    ]
}

fn structure_member<'s>(
    service: &'s Service,
    shape: &ShapeId,
    name: &str,
) -> Option<&'s crate::ir::Member> {
    match service.shapes.get(shape)? {
        Shape::Structure(s) | Shape::Union(s) => s.member(name),
        _ => None,
    }
}

fn structure_member_mut<'s>(
    service: &'s mut Service,
    shape: &ShapeId,
    name: &str,
) -> Option<&'s mut crate::ir::Member> {
    match service.shapes.get_mut(shape)? {
        Shape::Structure(s) | Shape::Union(s) => s.members.iter_mut().find(|m| m.name == name),
        _ => None,
    }
}

fn error_info<'s>(service: &'s Service, shape: &ShapeId) -> Option<&'s ErrorInfo> {
    match service.shapes.get(shape)? {
        Shape::Structure(s) => s.error.as_ref(),
        _ => None,
    }
}

/// The entry for `name` in `map` becomes the release's entry for the
/// member it called `older`, or goes when the release has none.
fn restore_entry<T: Clone>(
    map: &mut BTreeMap<String, T>,
    then: Option<&BTreeMap<String, T>>,
    name: &str,
    older: &str,
) {
    map.remove(name);
    if let Some(value) = then.and_then(|then| then.get(older)) {
        map.insert(name.to_owned(), value.clone());
    }
}

/// Where a retyped member travels, as the release's operation bound it
/// (by its older name, now `member`): a label, a query parameter, a header,
/// a body member or the payload, and its encodings. Each list keeps member
/// order, `order` being the structure's members.
fn restore_location(
    bindings: &mut Bindings,
    then: &Bindings,
    member: &str,
    older: &str,
    order: &[String],
) {
    let named = |found: bool| found.then(|| member.to_owned());
    place(
        &mut bindings.labels,
        named(then.labels.iter().any(|l| l == older)),
        String::as_str,
        member,
        order,
    );
    place(
        &mut bindings.body,
        named(then.body.iter().any(|b| b == older)),
        String::as_str,
        member,
        order,
    );
    for (list, older_list) in [
        (&mut bindings.query, &then.query),
        (&mut bindings.headers, &then.headers),
    ] {
        place(
            list,
            older_list
                .iter()
                .find(|b| b.member == older)
                .map(|b| crate::ir::Binding {
                    member: member.to_owned(),
                    name: b.name.clone(),
                }),
            |b| &b.member,
            member,
            order,
        );
    }
    if bindings
        .payload
        .as_ref()
        .is_some_and(|p| p.member == member)
        || then.payload.as_ref().is_some_and(|p| p.member == older)
    {
        bindings.payload = renamed_payload(then.payload.as_ref(), member, older);
    }
    restore_entry(
        &mut bindings.timestamp_formats,
        Some(&then.timestamp_formats),
        member,
        older,
    );
    restore_entry(
        &mut bindings.header_encodings,
        Some(&then.header_encodings),
        member,
        older,
    );
}

/// The release's payload binding when it is the member's, under the
/// member's current name; none when the release sent the member otherwise.
fn renamed_payload(
    then: Option<&crate::ir::Payload>,
    member: &str,
    older: &str,
) -> Option<crate::ir::Payload> {
    then.filter(|p| p.member == older)
        .map(|p| crate::ir::Payload {
            member: member.to_owned(),
            ..p.clone()
        })
}

/// `list` without its entry for `member`, then with `entry`, if any, before
/// the first entry for a member `order` lists after `member`.
fn place<T>(
    list: &mut Vec<T>,
    entry: Option<T>,
    name: impl Fn(&T) -> &str,
    member: &str,
    order: &[String],
) {
    list.retain(|item| name(item) != member);
    let Some(entry) = entry else {
        return;
    };
    let rank = |item: &str| order.iter().position(|m| m == item);
    let at = rank(member);
    let index = list
        .iter()
        .position(|item| match (rank(name(item)), at) {
            (Some(other), Some(at)) => other > at,
            _ => false,
        })
        .unwrap_or(list.len());
    list.insert(index, entry);
}

/// `segments`, a member path from `root` through `shapes`, with each
/// segment `rename` gives another name for renamed: `rename` is asked for
/// the structure that holds the member and the member's name in `shapes`.
/// Each segment is resolved before it is renamed, so one pass renames a
/// path through several renamed members. A path may cross a list to its
/// element; it stops where a segment does not resolve.
pub fn rename_path(
    shapes: &BTreeMap<ShapeId, Shape>,
    root: Option<&ShapeId>,
    segments: &mut [String],
    rename: impl Fn(&ShapeId, &str) -> Option<String>,
) {
    let mut current = root.cloned();
    for segment in segments.iter_mut() {
        let Some(mut id) = current.take() else {
            return;
        };
        if let Some(Shape::List(list)) = shapes.get(&id) {
            id = list.member.target.clone();
        }
        let Some(member) = shapes
            .get(&id)
            .and_then(|s| s.members().into_iter().find(|m| m.name == *segment))
        else {
            return;
        };
        current = Some(member.target.clone());
        if let Some(name) = rename(&id, segment) {
            *segment = name;
        }
    }
}

/// The current permission an older requirement names: the primary of the
/// permission the release's `clause` requires, found in the current model
/// by its resource's authorization name and its value. A legacy handler
/// checks it on the release's input, so the resource's identifiers (and
/// parents, when the release recorded them) must not have changed, unless
/// the handler discharges the clause itself. `Err` says what the clause
/// requires that the current model cannot check.
pub fn current_permission(
    current: &BTreeMap<ShapeId, ResourcePermissions>,
    older: &BTreeMap<ShapeId, ResourcePermissions>,
    clause: &crate::ir::Requirement,
) -> Result<(ShapeId, String), String> {
    let resource = older
        .get(&clause.resource)
        .ok_or_else(|| format!("permissions of `{}`, which declares none", clause.resource))?;
    let permission = resource
        .permission(&clause.permission)
        .map(|p| resource.primary(p))
        .ok_or_else(|| format!("`{}` on `{}`", clause.permission, resource.name))?;
    let gone = || {
        format!(
            "`{}` on `{}`, which the current model no longer declares",
            permission.value, resource.name
        )
    };
    let (id, now) = current
        .iter()
        .find(|(_, now)| now.name == resource.name)
        .ok_or_else(gone)?;
    let symbol = now
        .permissions
        .iter()
        .find(|p| p.value == permission.value)
        .map(|p| now.primary(p).symbol.clone())
        .ok_or_else(gone)?;
    // A binding is positional: the old input's members bind the release's
    // identifiers in order, and the check names the current description.
    // Unless both list the same identifiers in the same order, a member would
    // bind the wrong one (a resource moved from one parent to another keeps
    // its count), so anything but an unchanged list is refused. A move to a
    // parent whose identifier has the same name (or none) keeps the list, so
    // the parents are compared too, when the release recorded them (one
    // frozen before they were has none, and is compared by identifiers
    // alone).
    if clause.mode != Mode::Handler && now.identifiers != resource.identifiers {
        return Err(format!(
            "`{}` on `{}`, whose identifiers have changed since ({} then, {} now)",
            permission.value,
            resource.name,
            identifier_list(&resource.identifiers),
            identifier_list(&now.identifiers)
        ));
    }
    if clause.mode != Mode::Handler
        && let Some(then) = &resource.parents
        && now.parents.as_ref() != Some(then)
    {
        return Err(format!(
            "`{}` on `{}`, whose parent resources have changed since ({} then, {} now)",
            permission.value,
            resource.name,
            identifier_list(then),
            identifier_list(now.parents.as_deref().unwrap_or_default())
        ));
    }
    Ok((id.clone(), symbol))
}

fn identifier_list(identifiers: &[String]) -> String {
    format!("`({})`", identifiers.join(", "))
}
