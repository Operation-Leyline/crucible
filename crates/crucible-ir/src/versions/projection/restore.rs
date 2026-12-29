use super::{
    Undo, current_permission, error_info, members_mut, place, renamed_payload, restore_entry,
    restore_location, structure_member, structure_member_mut,
};
use crate::ShapeId;
use crate::ir::{Operation, Requirements, Shape, Uri, Value};

impl Undo<'_> {
    /// `remove operation Op`: the release's operation, with its own input
    /// and output as the release has them, the errors only it used, and its
    /// requirements mapped to today's permissions.
    pub(super) fn restore_operation(&mut self, id: &ShapeId) {
        let Some(older) = self.frozen_operations.get(id).copied() else {
            self.problem(
                id,
                format!(
                    "`remove operation {}` names an operation the release does not have",
                    id.name()
                ),
            );
            return;
        };
        if self.out.operations.iter().any(|op| &op.id == id) {
            self.problem(
                id,
                format!(
                    "`remove operation {}` restores an operation the newer model has again; the projection would hold two",
                    id.name()
                ),
            );
            return;
        }
        let mut operation = older.clone();
        self.map_requirements(&mut operation);
        // Its own shapes are the release's whole (decision 74): nothing
        // added since has a place in them.
        for own in older.input.iter().chain(&older.output) {
            self.copy_shape(own);
        }
        for error in &older.errors {
            if !self.out.shapes.contains_key(error) {
                self.copy_shape(error);
            }
        }
        self.restored.insert(id.clone());
        self.operations.insert(id.clone());
        self.out.operations.push(operation);
    }

    /// A restored operation's requirements, which a legacy handler checks on
    /// the release's input, name the current permissions (as
    /// docs/permissions.md §7.3 has them).
    fn map_requirements(&mut self, operation: &mut Operation) {
        let id = operation.id.clone();
        let (Requirements::List { clauses, .. } | Requirements::Partial { clauses, .. }) =
            &mut operation.requirements
        else {
            return;
        };
        let mut problems = Vec::new();
        for clause in clauses.iter_mut() {
            match current_permission(&self.out.permissions, &self.frozen.permissions, clause) {
                Ok((resource, symbol)) => {
                    clause.resource = resource;
                    clause.permission = symbol;
                }
                Err(problem) => problems.push(problem),
            }
        }
        for problem in problems {
            self.problem(
                &id,
                format!(
                    "`remove operation {}` restores an operation that requires {problem}",
                    id.name()
                ),
            );
        }
    }

    /// `reshape S`: the release's definition of `S`.
    pub(super) fn restore_shape(&mut self, old: &ShapeId, new: &ShapeId) {
        if !self.frozen.shapes.contains_key(old) {
            self.problem(
                old,
                format!(
                    "`reshape {}` names a shape the release does not have",
                    old.name()
                ),
            );
            return;
        }
        if !self.out.shapes.contains_key(new) {
            self.problem(
                new,
                format!(
                    "`reshape {}` names a shape the newer model no longer has",
                    new.name()
                ),
            );
            return;
        }
        if old != new {
            self.redirect(new, old);
            self.reshaped.insert(new.clone());
        }
        self.copy_shape(old);
    }

    /// Points what names `from` at `to` instead: a reshaped definition
    /// the two releases give different ids.
    fn redirect(&mut self, from: &ShapeId, to: &ShapeId) {
        for root in &mut self.out.export_roots {
            if root == from {
                *root = to.clone();
            }
        }
        self.out.export_roots.sort();
        self.out.export_roots.dedup();
        for operation in &mut self.out.operations {
            for slot in [&mut operation.input, &mut operation.output] {
                if slot.as_ref() == Some(from) {
                    *slot = Some(to.clone());
                }
            }
        }
        for channel in &mut self.out.channels {
            for root in [&mut channel.client_message, &mut channel.server_message] {
                if root == from {
                    *root = to.clone();
                }
            }
        }
        for shape in self.out.shapes.values_mut() {
            for member in members_mut(shape) {
                if &member.target == from {
                    member.target = to.clone();
                }
            }
        }
        for target in self.out.doc_links.values_mut() {
            if &target.root() == from {
                *target = match target.member() {
                    Some(member) => to.with_member(member),
                    None => to.clone(),
                };
            }
        }
    }

    /// Copies the release's `id` into the projection, over what the newer
    /// model has there, then each target it reaches that the projection
    /// lacks.
    fn copy_shape(&mut self, id: &ShapeId) {
        let frozen = self.frozen;
        let Some(shape) = frozen.shapes.get(id) else {
            self.problem(
                id,
                format!("the release does not define {id}, which a restored definition names"),
            );
            return;
        };
        self.out.shapes.insert(id.clone(), shape.clone());
        self.restored.insert(id.clone());
        self.changed.insert(id.clone());
        for member in shape.members() {
            self.resolve(&member.target);
        }
    }

    /// A target of a restored definition: the projection's when it has
    /// the id, else the release's, copied with what it reaches.
    pub(super) fn resolve(&mut self, target: &ShapeId) {
        if !self.out.shapes.contains_key(target) {
            self.copy_shape(target);
        }
    }

    /// `add Enum.V downgrade W`: `V` is not in the release. A default that
    /// names `V`, on a member added since, names `W`, as the release's
    /// clients receive it.
    pub(super) fn remove_value(&mut self, enumeration: &ShapeId, value: &str, downgrade: &str) {
        // The wire values of `V` and `W`, as defaults hold them.
        let wires = match self.out.shapes.get_mut(enumeration) {
            Some(Shape::Enum(e)) => {
                let wire = |name: &str| {
                    e.values
                        .iter()
                        .find(|v| v.name == name)
                        .map(|v| Value::String(v.value.clone()))
                };
                let wires = (wire(value), wire(downgrade));
                e.values.retain(|v| v.name != value);
                wires
            }
            Some(Shape::IntEnum(e)) => {
                let wire = |name: &str| {
                    e.values
                        .iter()
                        .find(|v| v.name == name)
                        .map(|v| Value::from(v.value))
                };
                let wires = (wire(value), wire(downgrade));
                e.values.retain(|v| v.name != value);
                wires
            }
            Some(Shape::Union(union)) if union.member(value).is_some() => {
                union.members.retain(|member| member.name != value);
                self.changed.insert(enumeration.clone());
                return;
            }
            _ => (None, None),
        };
        let (Some(added), downgraded) = wires else {
            self.problem(
                &enumeration.with_member(value),
                format!(
                    "`add {}.{value}` names a value the newer model no longer has",
                    enumeration.name()
                ),
            );
            return;
        };
        self.changed.insert(enumeration.clone());
        let mut stranded = false;
        for shape in self.out.shapes.values_mut() {
            for member in members_mut(shape) {
                if &member.target != enumeration {
                    continue;
                }
                for slot in [&mut member.default, &mut member.wire_default] {
                    if slot.as_ref() == Some(&added) {
                        match &downgraded {
                            Some(wire) => *slot = Some(wire.clone()),
                            None => stranded = true,
                        }
                    }
                }
            }
        }
        if stranded {
            self.problem(
                &enumeration.with_member(downgrade),
                format!(
                    "`add {}.{value} downgrade {downgrade}`: a default names `{value}`, and the newer model no longer has `{downgrade}`",
                    enumeration.name()
                ),
            );
        }
    }

    /// `add Op.errors E downgrade F`: `E` is not among the release's errors
    /// of `Op`; the shapes recomputed later drop it if nothing else reaches it.
    pub(super) fn remove_error(&mut self, operation: &ShapeId, error: &ShapeId) {
        let Some(op) = self
            .out
            .operations
            .iter_mut()
            .find(|op| &op.id == operation)
        else {
            self.problem(
                operation,
                format!(
                    "`add {}.errors {}` names an operation the newer model no longer has",
                    operation.name(),
                    error.name()
                ),
            );
            return;
        };
        let before = op.errors.len();
        op.errors.retain(|id| id != error);
        if op.errors.len() == before {
            self.problem(
                operation,
                format!(
                    "`add {}.errors {}` names an error the operation no longer has",
                    operation.name(),
                    error.name()
                ),
            );
            return;
        }
        self.changed_operations.insert(operation.clone());
    }

    /// `move Op from M "/old"`: the release's route.
    pub(super) fn restore_route(&mut self, operation: &ShapeId, method: &str, uri: &Uri) {
        let Some(op) = self
            .out
            .operations
            .iter_mut()
            .find(|op| &op.id == operation)
        else {
            self.problem(
                operation,
                format!(
                    "`move {}` names an operation the newer model no longer has",
                    operation.name()
                ),
            );
            return;
        };
        op.method = method.to_owned();
        op.uri = uri.clone();
        self.changed_operations.insert(operation.clone());
    }

    /// `retype S.m -> T`: the release's member whole (target, constraints,
    /// timestamp format, default, requiredness, documentation), at its
    /// current name and position, with the release's timestamp formats and
    /// header encodings for it.
    pub(super) fn restore_member(
        &mut self,
        old: &ShapeId,
        new: &ShapeId,
        member: &str,
        older: &str,
    ) {
        if self.whole(new) {
            return;
        }
        let Some(frozen) = structure_member(self.frozen, old, older).cloned() else {
            self.problem(
                &old.with_member(older),
                format!(
                    "`retype {}.{member}` names a member the release does not have",
                    new.name()
                ),
            );
            return;
        };
        let Some(slot) = structure_member_mut(&mut self.out, new, member) else {
            self.problem(
                &new.with_member(member),
                format!(
                    "`retype {}.{member}` names a member the newer model no longer has",
                    new.name()
                ),
            );
            return;
        };
        let target = frozen.target.clone();
        *slot = frozen;
        slot.name = member.to_owned();
        self.changed.insert(new.clone());
        self.restored_members.insert(new.with_member(member));
        self.resolve(&target);
        // Where the member travels is the release's too, whole: a body
        // member, a header or a payload, with its kind, media type and
        // encodings. A release with no binding to take from leaves it as it
        // is: nothing in the IR could derive one.
        let order: Vec<String> = match self.out.shapes.get(new) {
            Some(Shape::Structure(s) | Shape::Union(s)) => {
                s.members.iter().map(|m| m.name.clone()).collect()
            }
            _ => Vec::new(),
        };
        let frozen_operations = &self.frozen_operations;
        for operation in &mut self.out.operations {
            let Some(older_operation) = frozen_operations.get(&operation.id).copied() else {
                continue;
            };
            if operation.input.as_ref() == Some(new) {
                restore_location(
                    &mut operation.request,
                    &older_operation.request,
                    member,
                    older,
                    &order,
                );
            }
            if operation.output.as_ref() == Some(new) {
                restore_location(
                    &mut operation.response,
                    &older_operation.response,
                    member,
                    older,
                    &order,
                );
            }
        }
        let older_error = error_info(self.frozen, old);
        if let Some(Shape::Structure(s)) = self.out.shapes.get_mut(new)
            && let Some(error) = &mut s.error
            && let Some(then) = older_error
        {
            place(
                &mut error.headers,
                then.headers
                    .iter()
                    .find(|b| b.member == older)
                    .map(|b| crate::ir::Binding {
                        member: member.to_owned(),
                        name: b.name.clone(),
                    }),
                |b| &b.member,
                member,
                &order,
            );
            if error.payload.as_ref().is_some_and(|p| p.member == member)
                || then.payload.as_ref().is_some_and(|p| p.member == older)
            {
                error.payload = renamed_payload(then.payload.as_ref(), member, older);
            }
            restore_entry(
                &mut error.timestamp_formats,
                Some(&then.timestamp_formats),
                member,
                older,
            );
            restore_entry(
                &mut error.header_encodings,
                Some(&then.header_encodings),
                member,
                older,
            );
        }
    }

    /// `require S.m`: the release's requiredness and default for the member.
    pub(super) fn restore_requiredness(
        &mut self,
        old: &ShapeId,
        new: &ShapeId,
        member: &str,
        older: &str,
    ) {
        if self.whole(new) {
            return;
        }
        let Some(frozen) = structure_member(self.frozen, old, older).cloned() else {
            self.problem(
                &old.with_member(older),
                format!(
                    "`require {}.{member}` names a member the release does not have",
                    new.name()
                ),
            );
            return;
        };
        let Some(slot) = structure_member_mut(&mut self.out, new, member) else {
            self.problem(
                &new.with_member(member),
                format!(
                    "`require {}.{member}` names a member the newer model no longer has",
                    new.name()
                ),
            );
            return;
        };
        slot.required = frozen.required;
        slot.default = frozen.default;
        slot.wire_default = frozen.wire_default;
        self.changed.insert(new.clone());
    }
}
