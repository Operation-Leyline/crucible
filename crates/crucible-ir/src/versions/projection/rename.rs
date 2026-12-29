use std::collections::BTreeMap;

use super::{Undo, error_info, members_mut, rename_path};
use crate::ShapeId;
use crate::ir::permissions::Binding as PermissionBinding;
use crate::ir::{
    Bindings, ErrorInfo, Requirements, ResourceMemberBindings, Segment, Shape, Uri, Value,
};

impl Undo<'_> {
    /// `rename S.a -> b`: the member, or enum value, is `a` again, with the
    /// release's bindings for it, and every path through it says `a`.
    pub(super) fn rename(&mut self, old: &ShapeId, new: &ShapeId, from: &str, to: &str) {
        if self.whole(new) {
            return;
        }
        let (present, taken) = match self.out.shapes.get(new) {
            Some(Shape::Structure(s) | Shape::Union(s)) => {
                (s.member(to).is_some(), s.member(from).is_some())
            }
            Some(Shape::Enum(e)) => (
                e.values.iter().any(|v| v.name == to),
                e.values.iter().any(|v| v.name == from),
            ),
            Some(Shape::IntEnum(e)) => (
                e.values.iter().any(|v| v.name == to),
                e.values.iter().any(|v| v.name == from),
            ),
            _ => (false, false),
        };
        if taken {
            self.problem(
                &new.with_member(from),
                format!(
                    "`rename {}.{from} -> {to}` restores `{from}`, which the newer model has again",
                    new.name()
                ),
            );
            return;
        }
        if !present {
            self.problem(
                &new.with_member(to),
                format!(
                    "`rename {}.{from} -> {to}` names a member the newer model no longer has",
                    new.name()
                ),
            );
            return;
        }
        if !crate::versions::has(self.frozen, &old.with_member(from)) {
            self.problem(
                &old.with_member(from),
                format!(
                    "`rename {}.{from} -> {to}` names a member the release does not have",
                    new.name()
                ),
            );
            return;
        }
        if matches!(
            self.out.shapes.get(new),
            Some(Shape::Enum(_) | Shape::IntEnum(_))
        ) {
            self.rename_value(old, new, from, to);
        } else {
            self.rename_member(old, new, from, to);
        }
        self.changed.insert(new.clone());
        let (renamed, restored) = (new.with_member(to), new.with_member(from));
        if self.restored_members.remove(&renamed) {
            self.restored_members.insert(restored.clone());
        }
        for usage in &mut self.out.requirements {
            if usage.shape == renamed {
                usage.shape = restored.clone();
            }
        }
        for target in self.out.doc_links.values_mut() {
            if *target == renamed {
                *target = restored.clone();
            }
        }
    }

    /// An enum value renamed back, with the release's wire value; a default
    /// that names its newer value names the older one.
    fn rename_value(&mut self, old: &ShapeId, new: &ShapeId, from: &str, to: &str) {
        let older_wire = match self.frozen.shapes.get(old) {
            Some(Shape::Enum(e)) => e
                .values
                .iter()
                .find(|v| v.name == from)
                .map(|v| v.value.clone()),
            _ => None,
        };
        let mut newer_wire = None;
        match self.out.shapes.get_mut(new) {
            Some(Shape::Enum(e)) => {
                if let Some(value) = e.values.iter_mut().find(|v| v.name == to) {
                    value.name = from.to_owned();
                    if let Some(wire) = &older_wire {
                        newer_wire = Some(std::mem::replace(&mut value.value, wire.clone()));
                    }
                }
            }
            Some(Shape::IntEnum(e)) => {
                if let Some(value) = e.values.iter_mut().find(|v| v.name == to) {
                    value.name = from.to_owned();
                }
            }
            _ => {}
        }
        let (Some(newer_wire), Some(older_wire)) = (newer_wire, older_wire) else {
            return;
        };
        if newer_wire == older_wire {
            return;
        }
        let (newer_wire, older_wire) = (Value::String(newer_wire), Value::String(older_wire));
        for shape in self.out.shapes.values_mut() {
            for member in members_mut(shape) {
                if &member.target != new {
                    continue;
                }
                for slot in [&mut member.default, &mut member.wire_default] {
                    if slot.as_ref() == Some(&newer_wire) {
                        *slot = Some(older_wire.clone());
                    }
                }
            }
        }
    }

    /// A structure or union member renamed back: its bindings, its route
    /// label, and the pagination, idempotency, signature, permission and
    /// resource paths through it. A permission binding or `when` condition
    /// names the input as the release's clients send it, which is what the
    /// guard compares and the reference shows; the server authorizes a
    /// converted request by the current model's own requirements.
    fn rename_member(&mut self, old: &ShapeId, new: &ShapeId, from: &str, to: &str) {
        let frozen = self.frozen;
        // Paths are walked before the member is renamed, so each segment
        // still resolves; the operations and resources are taken out of the
        // model meanwhile, so its shapes can be read as they change.
        let mut operations = std::mem::take(&mut self.out.operations);
        let mut resources = std::mem::take(&mut self.out.resources);
        let shapes = &self.out.shapes;
        let rename = |root: Option<&ShapeId>, path: &mut Vec<String>| {
            rename_segments(shapes, root, path, new, to, from);
        };
        for operation in &mut operations {
            let input = operation.input.clone();
            let output = operation.output.clone();
            if let Some(p) = &mut operation.paginated {
                p.input_token = renamed_path(shapes, input.as_ref(), &p.input_token, new, to, from);
                p.output_token =
                    renamed_path(shapes, output.as_ref(), &p.output_token, new, to, from);
                if let Some(items) = &mut p.items {
                    *items = renamed_path(shapes, output.as_ref(), items, new, to, from);
                }
                if let Some(size) = &mut p.page_size {
                    *size = renamed_path(shapes, input.as_ref(), size, new, to, from);
                }
            }
            if let Requirements::List { clauses, .. } | Requirements::Partial { clauses, .. } =
                &mut operation.requirements
            {
                for clause in clauses {
                    for binding in &mut clause.bindings {
                        if let PermissionBinding::Member(path) = binding {
                            rename(input.as_ref(), path);
                        }
                    }
                    if let Some(when) = &mut clause.when {
                        for path in when.paths_mut() {
                            rename(input.as_ref(), path);
                        }
                    }
                }
            }
            for resource in resources.values_mut() {
                if let Some(bindings) = resource.bindings.get_mut(&operation.id) {
                    rename_resource_paths(
                        shapes,
                        input.as_ref(),
                        &mut bindings.input,
                        new,
                        to,
                        from,
                    );
                    rename_resource_paths(
                        shapes,
                        output.as_ref(),
                        &mut bindings.output,
                        new,
                        to,
                        from,
                    );
                }
            }
            let older = self.frozen_operations.get(&operation.id).copied();
            if input.as_ref() == Some(new) {
                rename_bindings(
                    &mut operation.request,
                    older.map(|op| &op.request),
                    to,
                    from,
                );
                rename_labels(&mut operation.uri, to, from);
                if operation.idempotency_token.as_deref() == Some(to) {
                    operation.idempotency_token = Some(from.to_owned());
                }
                if let Some(sender) = &mut operation.sender
                    && sender.signature == to
                {
                    sender.signature = from.to_owned();
                }
            }
            if output.as_ref() == Some(new) {
                rename_bindings(
                    &mut operation.response,
                    older.map(|op| &op.response),
                    to,
                    from,
                );
            }
        }
        self.out.operations = operations;
        self.out.resources = resources;
        let older_error = error_info(frozen, old);
        if let Some(Shape::Structure(s) | Shape::Union(s)) = self.out.shapes.get_mut(new) {
            if let Some(member) = s.members.iter_mut().find(|m| m.name == to) {
                member.name = from.to_owned();
            }
            if let Some(error) = &mut s.error {
                rename_error(error, older_error, to, from);
            }
        }
    }
}

/// A member renamed from `to` back to `from` in an operation's bindings,
/// each binding the release's own where it has one for `from`.
fn rename_bindings(bindings: &mut Bindings, older: Option<&Bindings>, to: &str, from: &str) {
    for label in &mut bindings.labels {
        if label == to {
            *label = from.to_owned();
        }
    }
    for name in &mut bindings.body {
        if name == to {
            *name = from.to_owned();
        }
    }
    for (list, then) in [
        (&mut bindings.query, older.map(|b| &b.query)),
        (&mut bindings.headers, older.map(|b| &b.headers)),
    ] {
        for binding in list.iter_mut().filter(|b| b.member == to) {
            *binding = then
                .and_then(|then| then.iter().find(|b| b.member == from))
                .cloned()
                .unwrap_or_else(|| crate::ir::Binding {
                    member: from.to_owned(),
                    name: binding.name.clone(),
                });
        }
    }
    if let Some(payload) = &mut bindings.payload
        && payload.member == to
    {
        *payload = older
            .and_then(|b| b.payload.as_ref())
            .filter(|p| p.member == from)
            .cloned()
            .unwrap_or_else(|| crate::ir::Payload {
                member: from.to_owned(),
                ..payload.clone()
            });
    }
    rekey(
        &mut bindings.timestamp_formats,
        older.map(|b| &b.timestamp_formats),
        to,
        from,
    );
    rekey(
        &mut bindings.header_encodings,
        older.map(|b| &b.header_encodings),
        to,
        from,
    );
}

/// A member renamed back in an error's own bindings.
fn rename_error(error: &mut ErrorInfo, older: Option<&ErrorInfo>, to: &str, from: &str) {
    if error.reason_member.as_deref() == Some(to) {
        error.reason_member = Some(from.to_owned());
    }
    for binding in error.headers.iter_mut().filter(|b| b.member == to) {
        *binding = older
            .and_then(|e| e.headers.iter().find(|b| b.member == from))
            .cloned()
            .unwrap_or_else(|| crate::ir::Binding {
                member: from.to_owned(),
                name: binding.name.clone(),
            });
    }
    if let Some(payload) = &mut error.payload
        && payload.member == to
    {
        payload.member = from.to_owned();
    }
    rekey(
        &mut error.timestamp_formats,
        older.map(|e| &e.timestamp_formats),
        to,
        from,
    );
    rekey(
        &mut error.header_encodings,
        older.map(|e| &e.header_encodings),
        to,
        from,
    );
}

/// The entry for `to` becomes the entry for `from`: the release's when it
/// has one, else the newer one renamed.
fn rekey<T: Clone>(
    map: &mut BTreeMap<String, T>,
    older: Option<&BTreeMap<String, T>>,
    to: &str,
    from: &str,
) {
    if let Some(value) = map.remove(to) {
        let value = older
            .and_then(|older| older.get(from))
            .cloned()
            .unwrap_or(value);
        map.insert(from.to_owned(), value);
    }
}

/// A route label renamed back.
fn rename_labels(uri: &mut Uri, to: &str, from: &str) {
    for segment in &mut uri.segments {
        if let Segment::Label(name) = segment
            && name == to
        {
            *name = from.to_owned();
        }
    }
    for name in &mut uri.greedy_labels {
        if name == to {
            *name = from.to_owned();
        }
    }
}

/// `path`, from `root`, with each segment that names member `to` of
/// `shape` naming `from`. A path may cross a list to its element.
fn renamed_path(
    shapes: &BTreeMap<ShapeId, Shape>,
    root: Option<&ShapeId>,
    path: &str,
    shape: &ShapeId,
    to: &str,
    from: &str,
) -> String {
    let mut segments: Vec<String> = path.split('.').map(str::to_owned).collect();
    rename_segments(shapes, root, &mut segments, shape, to, from);
    segments.join(".")
}

fn rename_segments(
    shapes: &BTreeMap<ShapeId, Shape>,
    root: Option<&ShapeId>,
    segments: &mut [String],
    shape: &ShapeId,
    to: &str,
    from: &str,
) {
    rename_path(shapes, root, segments, |id, segment| {
        (id == shape && segment == to).then(|| from.to_owned())
    });
}

fn rename_resource_paths(
    shapes: &BTreeMap<ShapeId, Shape>,
    root: Option<&ShapeId>,
    bindings: &mut ResourceMemberBindings,
    shape: &ShapeId,
    to: &str,
    from: &str,
) {
    for path in bindings
        .identifiers
        .values_mut()
        .chain(bindings.properties.values_mut())
    {
        rename_segments(shapes, root, path, shape, to, from);
    }
    let collections = std::mem::take(&mut bindings.collections);
    for (name, mut inner) in collections {
        // A collection's bindings are relative to each element.
        let element = root
            .and_then(|id| shapes.get(id))
            .and_then(|s| s.members().into_iter().find(|m| m.name == name))
            .and_then(|m| match shapes.get(&m.target) {
                Some(Shape::List(list)) => Some(list.member.target.clone()),
                Some(Shape::Map(map)) => Some(map.value.target.clone()),
                _ => None,
            });
        rename_resource_paths(shapes, element.as_ref(), &mut inner, shape, to, from);
        let name = match root {
            Some(root) if root == shape && name == to => from.to_owned(),
            _ => name,
        };
        bindings.collections.insert(name, inner);
    }
}
