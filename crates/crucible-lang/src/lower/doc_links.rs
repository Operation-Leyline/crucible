use std::collections::{BTreeMap, BTreeSet};

use crucible_ir::ShapeId;
use crucible_ir::ir::{Operation as IrOperation, Shape};

use super::{Lowerer, Pending, is_type, prelude_kind};
use crate::ast::{BodyKind, Decl, Doc};
use crate::span::Span;

impl<'a> Lowerer<'a> {
    /// A doc comment's text, its `[Name]` links (decision 80) recorded to
    /// be resolved when every shape is lowered ([`Self::resolve_doc_links`]).
    pub(super) fn doc(&mut self, file: usize, doc: Option<&Doc>) -> Option<String> {
        let doc = doc?;
        for link in crucible_ir::doc_links::links(&doc.text) {
            let span = doc.source_span(link.label_span);
            self.doc_link_sites
                .insert((link.label, file, span.start, span.end));
        }
        Some(doc.text.clone())
    }

    /// A migration's or its step's doc comment: its links are checked as
    /// any other's, except that one may name what the release `from` had
    /// ([`Self::resolve_doc_links`]).
    pub(super) fn migration_doc(&mut self, file: usize, doc: Option<&Doc>, from: &str) {
        let Some(doc) = doc else {
            return;
        };
        for link in crucible_ir::doc_links::links(&doc.text) {
            let span = doc.source_span(link.label_span);
            self.migration_link_sites.insert((
                link.label,
                file,
                span.start,
                span.end,
                from.to_owned(),
            ));
        }
    }

    /// What each doc link names (decision 80): a declaration of the package
    /// or its imports, or a member, enum value or operation input or output
    /// member of one, by id. A link that names nothing is an error. A
    /// prelude type, and a declaration that is not an operation, type,
    /// resource or service (a template, metadata, rule), is accepted with no
    /// entry, so it renders as plain text.
    ///
    /// Returns the table, and for each `[Operation.member]` label the
    /// operation it names. `service` is `None` when no service is lowered:
    /// the links are still checked, so every package reports its own.
    pub(super) fn resolve_doc_links(
        &mut self,
        service: Option<&ShapeId>,
        operations: &[&IrOperation],
        shapes: &BTreeMap<ShapeId, Shape>,
    ) -> (BTreeMap<String, ShapeId>, BTreeMap<String, ShapeId>) {
        if !self.rejected_bodies.is_empty() {
            return self.resolve_colliding_body_doc_links(service, operations, shapes);
        }
        let mut links = BTreeMap::new();
        let mut owners = BTreeMap::new();
        for (label, file, start, end) in std::mem::take(&mut self.doc_link_sites) {
            match self.doc_link(&label, service, operations, shapes) {
                Ok(Some((id, owner))) => {
                    if let Some(owner) = owner {
                        owners.insert(label.clone(), owner);
                    }
                    links.insert(label, id);
                }
                Ok(None) => {}
                Err(message) => self.error(file, Span { start, end }, message),
            }
        }
        // A migration describes what changed, so its documentation may name
        // what the release it comes from had: a removed operation, a
        // member's older name. Such a label links nothing, and renders as
        // its text; one the current model has links as any other.
        let mut releases: BTreeMap<String, Option<crucible_ir::ir::Service>> = BTreeMap::new();
        for (label, file, start, end, from) in std::mem::take(&mut self.migration_link_sites) {
            match self.doc_link(&label, service, operations, shapes) {
                Ok(Some((id, owner))) => {
                    if let Some(owner) = owner {
                        owners.insert(label.clone(), owner);
                    }
                    links.insert(label, id);
                }
                Ok(None) => {}
                Err(message) => {
                    let release = releases.entry(from.clone()).or_insert_with(|| {
                        let dir = self.releases.as_ref()?;
                        let path = dir.join(crate::release::file_name(&from).ok()?);
                        crate::release::load(&path).ok()
                    });
                    if !release
                        .as_ref()
                        .is_some_and(|release| names_in_release(release, &label))
                    {
                        // Name the release before the advice on brackets.
                        let release = format!(
                            ", nor in release \"{from}\", which this migration comes from;"
                        );
                        let message = match message.split_once(';') {
                            Some((what, advice)) => format!("{what}{release}{advice}"),
                            None => format!("{message}{release}"),
                        };
                        self.error(file, Span { start, end }, message);
                    }
                }
            }
        }
        (links, owners)
    }

    fn doc_link(
        &self,
        label: &str,
        service: Option<&ShapeId>,
        operations: &[&IrOperation],
        shapes: &BTreeMap<ShapeId, Shape>,
    ) -> Result<Option<(ShapeId, Option<ShapeId>)>, String> {
        let (name, member) = crucible_ir::doc_links::split(label);
        let Some(decl) = self.decl(name) else {
            if prelude_kind(name).is_some() {
                return match member {
                    None => Ok(None),
                    Some(_) => Err(format!(
                        "the doc link `[{label}]` names nothing: `{name}` is a prelude type, with no members"
                    )),
                };
            }
            if self.rule_names.contains(name) {
                return match member {
                    None => Ok(None),
                    Some(_) => Err(format!(
                        "the doc link `[{label}]` names nothing: `{name}` is a rule, with no members"
                    )),
                };
            }
            return Err(format!(
                "the doc link `[{label}]` names nothing in this package or its imports; write `\\[{label}]` or a code span if it is not a link"
            ));
        };
        let id = self.ref_id(name);
        let Some(member) = member else {
            return Ok(match &decl.item.decl {
                Decl::Service(_) => service.filter(|s| s.name() == name).cloned(),
                Decl::Operation(_) | Decl::Resource(_) => Some(id),
                decl if is_type(decl) => Some(id),
                _ => None,
            }
            .map(|id| (id, None)));
        };
        let no_member = |why: String| Err(format!("the doc link `[{label}]` names nothing: {why}"));
        match &decl.item.decl {
            Decl::Operation(_) => {
                // The input's member first: what a caller sends is what
                // operation documentation names most.
                let op = operations.iter().find(|op| op.id == id);
                let sides = op
                    .into_iter()
                    .flat_map(|op| op.input.iter().chain(&op.output));
                for side in sides {
                    if shapes
                        .get(side)
                        .is_some_and(|s| s.members().iter().any(|m| m.name == member))
                    {
                        return Ok(Some((side.with_member(member), Some(id))));
                    }
                }
                no_member(format!(
                    "neither `{name}`'s input nor its output has a member `{member}`"
                ))
            }
            Decl::Structure(_) | Decl::Union(_) | Decl::Error(_) | Decl::Enum(_) => {
                let (found, what) = match shapes.get(&id) {
                    Some(Shape::Structure(s) | Shape::Union(s)) => {
                        (s.members.iter().any(|m| m.name == member), "member")
                    }
                    Some(Shape::Enum(e)) => (e.values.iter().any(|v| v.name == member), "value"),
                    Some(Shape::IntEnum(e)) => (e.values.iter().any(|v| v.name == member), "value"),
                    _ => (false, "member"),
                };
                if found {
                    Ok(Some((id.with_member(member), None)))
                } else {
                    no_member(format!("`{name}` has no {what} `{member}`"))
                }
            }
            _ => no_member(format!(
                "`{name}` has no members to link; an operation, structure, union, error or enum does"
            )),
        }
    }
}

impl<'a> Lowerer<'a> {
    /// Check rejected bodies and every doc-link site in one isolated view.
    /// Each rejected side has its own identity there, so two operations, or
    /// both sides of one operation, cannot borrow each other's members.
    fn resolve_colliding_body_doc_links(
        &mut self,
        service: Option<&ShapeId>,
        operations: &[&IrOperation],
        shapes: &BTreeMap<ShapeId, Shape>,
    ) -> (BTreeMap<String, ShapeId>, BTreeMap<String, ShapeId>) {
        let mut probe = self.clone();
        probe.diagnostics.clear();
        probe.rejected_bodies.clear();
        let mut view_shapes = shapes.clone();
        let mut view_operations: Vec<IrOperation> = operations
            .iter()
            .map(|operation| (**operation).clone())
            .collect();
        let mut synthetic = BTreeSet::new();
        let mut next_id = 0;
        for (id, source) in &self.rejected_bodies {
            // Member lowering has source-map and semantic side effects. None
            // may change the retained body or another rejected body's checks.
            let mut body_probe = self.clone();
            body_probe.diagnostics.clear();
            body_probe.doc_link_sites.clear();
            body_probe.shapes = shapes.clone();
            body_probe.locate(id.clone(), source.file, source.body.span);
            body_probe.shapes.remove(id);
            body_probe.visiting.insert(id.clone());
            body_probe.pending.insert(id.clone(), Pending::Structure);
            body_probe.http_inputs.remove(id);
            body_probe.http_outputs.remove(id);
            match source.body.kind {
                BodyKind::Input => body_probe.http_inputs.insert(id.clone()),
                BodyKind::Output => body_probe.http_outputs.insert(id.clone()),
            };
            // Lower against the source id so diagnostics never name a
            // synthetic identity. Only the doc resolver sees this new id.
            let shape = body_probe.body_shape(id, source);
            let view_id = loop {
                let candidate =
                    ShapeId::new(crucible_ir::PRELUDE, &format!("__RejectedBody{next_id}"));
                next_id += 1;
                if !view_shapes.contains_key(&candidate) {
                    break candidate;
                }
            };
            view_shapes.insert(view_id.clone(), shape);
            synthetic.insert(view_id.clone());
            let operation_id = self.ref_id(&source.operation.name.name);
            for operation in view_operations
                .iter_mut()
                .filter(|op| op.id == operation_id)
            {
                match source.body.kind {
                    BodyKind::Input => operation.input = Some(view_id.clone()),
                    BodyKind::Output => operation.output = Some(view_id.clone()),
                }
            }
            probe.diagnostics.extend(body_probe.diagnostics);
            probe.doc_link_sites.extend(body_probe.doc_link_sites);
        }
        let operations: Vec<&IrOperation> = view_operations.iter().collect();
        let (mut links, mut owners) = probe.resolve_doc_links(service, &operations, &view_shapes);
        // A rejected member is valid to name in source, but has no published
        // target. Diagnostic-only ids must not enter the editor's best-effort IR.
        links.retain(|_, id| !synthetic.contains(&id.root()));
        owners.retain(|label, _| links.contains_key(label));
        self.doc_link_sites.clear();
        self.migration_link_sites.clear();
        self.diagnostics.extend(probe.diagnostics);
        (links, owners)
    }
}

/// Whether `label`, a doc link's, names something `release` has: an
/// operation, a shape, a member, an enum value, or an operation's input or
/// output member, by name, as a link in the current model would.
fn names_in_release(release: &crucible_ir::ir::Service, label: &str) -> bool {
    let (name, member) = crucible_ir::doc_links::split(label);
    let operation = release.operations.iter().find(|op| op.name() == name);
    let shape = release
        .shapes
        .iter()
        .find(|(id, _)| id.name() == name)
        .map(|(_, shape)| shape);
    let has = |shape: &Shape, member: &str| match shape {
        Shape::Enum(e) => e.values.iter().any(|value| value.name == member),
        Shape::IntEnum(e) => e.values.iter().any(|value| value.name == member),
        shape => shape.members().iter().any(|m| m.name == member),
    };
    match member {
        None => operation.is_some() || shape.is_some() || release.id.name() == name,
        Some(member) => {
            operation.is_some_and(|op| {
                op.input
                    .iter()
                    .chain(&op.output)
                    .filter_map(|side| release.shapes.get(side))
                    .any(|side| has(side, member))
            }) || shape.is_some_and(|shape| has(shape, member))
        }
    }
}
