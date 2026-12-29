use std::collections::{BTreeMap, BTreeSet};

use super::{Undo, insert_in_order, lifecycle_mut, reaches};
use crate::ir::{Bindings, Paginated, Service, Shape};
use crate::{Diagnostics, ShapeId};

impl Undo<'_> {
    /// What lowering derived, computed again for the projection, and what
    /// the projection holds that undo restored.
    pub(super) fn finish(
        mut self,
        newer: &Service,
        warnings: &mut Diagnostics,
    ) -> (Service, Vec<ShapeId>) {
        let frozen = self.frozen;
        self.authentication(newer);
        // Where restored input and output structures travel is the
        // release's: their bindings, route, tokens and pagination.
        for operation in &mut self.out.operations {
            if self.operations.contains(&operation.id) {
                continue;
            }
            let Some(older) = self.frozen_operations.get(&operation.id).copied() else {
                continue;
            };
            operation.response_mode = older.response_mode;
            let input = operation
                .input
                .as_ref()
                .is_some_and(|id| self.restored.contains(id));
            let output = operation
                .output
                .as_ref()
                .is_some_and(|id| self.restored.contains(id));
            if input {
                operation.request = older.request.clone();
                operation.uri = older.uri.clone();
                operation.idempotency_token = older.idempotency_token.clone();
                operation.sender = older.sender.clone();
            }
            if output {
                operation.response = older.response.clone();
            }
            if input || output {
                operation.paginated = match (&operation.paginated, &older.paginated) {
                    (Some(now), Some(then)) => {
                        let inputs = if input { then } else { now };
                        let outputs = if output { then } else { now };
                        Some(Paginated {
                            input_token: inputs.input_token.clone(),
                            page_size: inputs.page_size.clone(),
                            output_token: outputs.output_token.clone(),
                            items: outputs.items.clone(),
                        })
                    }
                    _ => older.paginated.clone(),
                };
            }
        }
        self.payload_bound();
        // The protocol's fixed headers follow from the bindings, which undo
        // may have restored: a body the release had, or did not.
        let protocol = self.out.protocol;
        for operation in &mut self.out.operations {
            operation.protocol_headers = protocol.request_headers(&operation.request);
            let has_value =
                protocol.response_has_value(operation.output.as_ref(), &operation.response);
            operation.response_protocol_headers = protocol.operation_response_headers(
                &operation.response,
                has_value,
                operation.response_mode,
            );
        }
        self.resources();
        self.examples(warnings);

        // Shapes: what the operations and errors reach, restored shapes
        // included, and whatever the newer model holds that nothing reaches,
        // as lowering left it.
        let extras: BTreeSet<ShapeId> = {
            let reached = reached(newer);
            newer
                .shapes
                .keys()
                .filter(|id| !reached.contains(*id))
                .cloned()
                .collect()
        };
        let reached = reached(&self.out);
        self.out
            .shapes
            .retain(|id, _| reached.contains(id) || extras.contains(id));
        self.out.recursive_groups = crate::ir::recursive_groups(&self.out.shapes);
        self.feature_uses();
        let present: BTreeSet<ShapeId> = self.out.shapes.keys().cloned().collect();
        self.out
            .resource_references
            .retain(|id, _| present.contains(id));
        // A restored definition's documentation links to what the release
        // linked it to, where the newer model has no label of its own or its
        // label's target is gone from the projection (a definition restored
        // under its older id).
        for (label, target) in &frozen.doc_links {
            if self.out.doc_link(label).is_some() {
                continue;
            }
            self.out.doc_links.insert(label.clone(), target.clone());
            match frozen.doc_link_operations.get(label) {
                Some(operation) => {
                    self.out
                        .doc_link_operations
                        .insert(label.clone(), operation.clone());
                }
                None => {
                    self.out.doc_link_operations.remove(label);
                }
            }
        }
        self.out.retain_doc_links();
        self.out
            .operations
            .sort_by(|a, b| a.id.name().cmp(b.id.name()));
        self.out.version = self.release.to_owned();
        self.out.api_version = newer.api_version.as_ref().map(|_| self.release.to_owned());
        // What undo took from the release and the projection still holds:
        // a shape nothing reaches any more was left out above.
        let out = &self.out;
        let restored = self
            .restored
            .iter()
            .chain(&self.restored_members)
            .filter(|id| crate::versions::has(out, id))
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        (self.out, restored)
    }

    /// Decision 74, for a payload: where the release sent a message's
    /// payload and the projection sends that payload again, the message has
    /// no body, so a member added since that would travel in it does not
    /// reach the release. Its older clients never sent it, and the release's
    /// message stays valid. Members bound to a label, query parameter or
    /// header still reach it, as any addition does; so does a member the
    /// release had.
    fn payload_bound(&mut self) {
        let frozen = self.frozen;
        // (message structure, the release's definition of it) per payload.
        let mut messages: Vec<(ShapeId, ShapeId)> = Vec::new();
        for operation in &mut self.out.operations {
            if self.operations.contains(&operation.id) {
                continue;
            }
            let Some(older) = self.frozen_operations.get(&operation.id).copied() else {
                continue;
            };
            for (shape, now, then, older_shape) in [
                (
                    &operation.input,
                    &mut operation.request,
                    &older.request,
                    &older.input,
                ),
                (
                    &operation.output,
                    &mut operation.response,
                    &older.response,
                    &older.output,
                ),
            ] {
                let (Some(shape), Some(older_shape)) = (shape, older_shape) else {
                    continue;
                };
                if now.payload.is_none() || then.payload.is_none() || now.body.is_empty() {
                    continue;
                }
                let Some(Shape::Structure(release)) = frozen.shapes.get(older_shape) else {
                    continue;
                };
                let dropped: Vec<String> = now
                    .body
                    .iter()
                    .filter(|member| release.member(member).is_none())
                    .cloned()
                    .collect();
                now.body.retain(|member| !dropped.contains(member));
                now.timestamp_formats
                    .retain(|member, _| !dropped.contains(member));
                now.header_encodings
                    .retain(|member, _| !dropped.contains(member));
                messages.push((shape.clone(), older_shape.clone()));
            }
        }
        // An error's body is every member it binds to no header.
        for (id, shape) in &mut self.out.shapes {
            let Shape::Structure(s) = shape else {
                continue;
            };
            let (Some(error), Some(Shape::Structure(release))) = (&s.error, frozen.shapes.get(id))
            else {
                continue;
            };
            let sent = release
                .error
                .as_ref()
                .is_some_and(|then| then.payload.is_some());
            if !sent || error.payload.is_none() {
                continue;
            }
            let headers: BTreeSet<&str> = error.headers.iter().map(|b| b.member.as_str()).collect();
            let payload = error.payload.as_ref().map(|p| p.member.clone());
            let before = s.members.len();
            s.members.retain(|m| {
                release.member(&m.name).is_some()
                    || headers.contains(m.name.as_str())
                    || payload.as_deref() == Some(m.name.as_str())
            });
            if s.members.len() != before {
                let kept: BTreeSet<&str> = s.members.iter().map(|m| m.name.as_str()).collect();
                if let Some(error) = &mut s.error {
                    error
                        .timestamp_formats
                        .retain(|member, _| kept.contains(member.as_str()));
                    error
                        .header_encodings
                        .retain(|member, _| kept.contains(member.as_str()));
                }
                self.changed.insert(id.clone());
            }
        }
        for (shape, older_shape) in messages {
            let operation_bindings: Vec<&Bindings> = self
                .out
                .operations
                .iter()
                .flat_map(|op| {
                    [
                        (op.input.as_ref() == Some(&shape)).then_some(&op.request),
                        (op.output.as_ref() == Some(&shape)).then_some(&op.response),
                    ]
                })
                .flatten()
                .collect();
            let bound: BTreeSet<String> = operation_bindings
                .iter()
                .flat_map(|b| {
                    b.labels
                        .iter()
                        .chain(&b.body)
                        .chain(b.query.iter().map(|q| &q.member))
                        .chain(b.headers.iter().map(|h| &h.member))
                        .chain(b.payload.as_ref().map(|p| &p.member))
                })
                .cloned()
                .collect();
            let Some(Shape::Structure(release)) = frozen.shapes.get(&older_shape) else {
                continue;
            };
            if let Some(Shape::Structure(s)) = self.out.shapes.get_mut(&shape) {
                let before = s.members.len();
                s.members
                    .retain(|m| release.member(&m.name).is_some() || bound.contains(&m.name));
                if s.members.len() != before {
                    self.changed.insert(shape.clone());
                }
            }
        }
    }

    /// An operation the release has authenticates as the release declared
    /// it; one added since as the newer model does. The service declares
    /// every scheme an operation names.
    fn authentication(&mut self, newer: &Service) {
        let frozen = self.frozen;
        let mut released = BTreeSet::new();
        for operation in &mut self.out.operations {
            if let Some(older) = self.frozen_operations.get(&operation.id) {
                operation.auth = older.auth.clone();
                operation.anonymous = older.anonymous;
                released.extend(older.auth.iter().cloned());
            }
        }
        let mut named: Vec<ShapeId> = newer.auth.clone();
        for scheme in self.out.operations.iter().flat_map(|op| &op.auth) {
            if !named.contains(scheme) {
                named.push(scheme.clone());
            }
        }
        // A scheme the release's operations name is the release's; one
        // only operations added since name is the newer model's.
        let mut schemes = BTreeMap::new();
        for scheme in named
            .iter()
            .chain(self.out.channels.iter().flat_map(|channel| &channel.auth))
        {
            let (first, second) = if released.contains(scheme) {
                (&frozen.auth_schemes, &newer.auth_schemes)
            } else {
                (&newer.auth_schemes, &frozen.auth_schemes)
            };
            if let Some(definition) = first.get(scheme).or_else(|| second.get(scheme)) {
                schemes.insert(scheme.clone(), definition.clone());
            }
        }
        self.out.auth = named;
        self.out.auth_schemes = schemes;
    }

    /// Resources keep the operations that remain; a restored operation
    /// rejoins its resource as the release bound it; an operation whose
    /// input or output undo changed binds as the release did.
    fn resources(&mut self) {
        let frozen = self.frozen;
        let operations: BTreeSet<ShapeId> =
            self.out.operations.iter().map(|op| op.id.clone()).collect();
        for resource in self.out.resources.values_mut() {
            for slot in lifecycle_mut(&mut resource.lifecycle) {
                if slot.as_ref().is_some_and(|id| !operations.contains(id)) {
                    *slot = None;
                }
            }
            resource.operations.retain(|id| operations.contains(id));
            resource
                .collection_operations
                .retain(|id| operations.contains(id));
            resource.bindings.retain(|id, _| operations.contains(id));
        }
        for operation in &mut self.out.operations {
            let restored = self.operations.contains(&operation.id);
            let changed = operation
                .input
                .iter()
                .chain(&operation.output)
                .any(|id| self.changed.contains(id));
            if !restored && !changed {
                continue;
            }
            if restored {
                let bound = operation
                    .resource
                    .as_ref()
                    .is_some_and(|id| self.out.resources.contains_key(id));
                if !bound {
                    operation.resource = None;
                }
            }
            for (id, resource) in &mut self.out.resources {
                let Some(older) = frozen.resources.get(id) else {
                    continue;
                };
                if restored {
                    insert_in_order(&mut resource.operations, &older.operations, &operation.id);
                    insert_in_order(
                        &mut resource.collection_operations,
                        &older.collection_operations,
                        &operation.id,
                    );
                    let mut was = older.lifecycle.clone();
                    for (slot, then) in lifecycle_mut(&mut resource.lifecycle)
                        .into_iter()
                        .zip(lifecycle_mut(&mut was))
                    {
                        if slot.is_none() && then.as_ref() == Some(&operation.id) {
                            *slot = then.take();
                        }
                    }
                }
                // A converted operation keeps the resources it binds now,
                // through the release's paths.
                if let Some(bindings) = older.bindings.get(&operation.id)
                    && (restored || resource.bindings.contains_key(&operation.id))
                {
                    resource
                        .bindings
                        .insert(operation.id.clone(), bindings.clone());
                }
            }
        }
        let roots: BTreeMap<ShapeId, (Option<ShapeId>, Option<ShapeId>)> = self
            .out
            .operations
            .iter()
            .map(|op| (op.id.clone(), (op.input.clone(), op.output.clone())))
            .collect();
        for resource in self.out.resources.values_mut() {
            for (id, bindings) in &mut resource.bindings {
                let Some((input, output)) = roots.get(id) else {
                    continue;
                };
                crate::audience::retain_resource_bindings(
                    &self.out.shapes,
                    input.as_ref(),
                    &mut bindings.input,
                );
                crate::audience::retain_resource_bindings(
                    &self.out.shapes,
                    output.as_ref(),
                    &mut bindings.output,
                );
            }
        }
    }

    /// An operation's examples: the release's when undo changed what it
    /// reaches, its own otherwise. One that does not hold at the release is
    /// left out, with a warning.
    fn examples(&mut self, warnings: &mut Diagnostics) {
        let changed = &self.changed;
        let shapes = &self.out.shapes;
        let mut examples = Vec::with_capacity(self.out.operations.len());
        for operation in &self.out.operations {
            let older = self.frozen_operations.get(&operation.id);
            let reaches_change = || {
                self.changed_operations.contains(&operation.id)
                    || reaches(shapes, operation, |id| changed.contains(id))
            };
            examples.push(match older {
                Some(older) if !self.operations.contains(&operation.id) && reaches_change() => {
                    older.examples.clone()
                }
                _ => operation.examples.clone(),
            });
        }
        for (operation, examples) in self.out.operations.iter_mut().zip(examples) {
            operation.examples = examples;
        }
        for index in 0..self.out.operations.len() {
            let operation = &self.out.operations[index];
            let mut kept = Vec::with_capacity(operation.examples.len());
            for example in &operation.examples {
                let problems = crate::validate::example_problems(&self.out, operation, example);
                if problems.is_empty() {
                    kept.push(example.clone());
                } else {
                    warnings.push(
                        &operation.id,
                        format!(
                            "example {:?} does not hold at release \"{}\" and is left out of it: {}",
                            example.title,
                            self.release,
                            problems.join("; ")
                        ),
                    );
                }
            }
            self.out.operations[index].examples = kept;
        }
    }

    /// Feature uses: the newer model's for what it kept, the release's for
    /// what undo restored from it.
    fn feature_uses(&mut self) {
        let out = &self.out;
        let exists = |shape: &ShapeId| {
            let root = shape.root();
            if root == out.id || out.operations.iter().any(|op| op.id == root) {
                return true;
            }
            match (out.shapes.get(&root), shape.member()) {
                (None, _) => false,
                (Some(_), None) => true,
                (Some(found), Some(name)) => found.members().iter().any(|m| m.name == name),
            }
        };
        let restored = |shape: &ShapeId| {
            self.restored.contains(&shape.root()) || self.restored_members.contains(shape)
        };
        let mut uses: BTreeSet<crate::FeatureUse> = out
            .requirements
            .iter()
            .filter(|usage| !restored(&usage.shape) && exists(&usage.shape))
            .cloned()
            .collect();
        uses.extend(
            self.frozen
                .requirements
                .iter()
                .filter(|usage| restored(&usage.shape) && exists(&usage.shape))
                .cloned(),
        );
        // A greedy label belongs to an operation's route, which undo may have
        // restored (`move`, a restored input): computed from the routes as
        // lowering computes it.
        let operations: BTreeSet<&ShapeId> = out.operations.iter().map(|op| &op.id).collect();
        uses.retain(|usage| {
            !matches!(
                usage.feature,
                crate::Feature::GreedyLabels | crate::Feature::ServerStreaming
            ) || !operations.contains(&usage.shape)
        });
        uses.extend(
            out.operations
                .iter()
                .filter(|op| !op.uri.greedy_labels.is_empty())
                .map(|op| crate::FeatureUse {
                    feature: crate::Feature::GreedyLabels,
                    shape: op.id.clone(),
                    source: ShapeId::prelude("http"),
                }),
        );
        self.out.requirements = uses.into_iter().collect();
        self.out.requirements.extend(
            self.out
                .operations
                .iter()
                .filter(|op| op.response_mode == crate::ir::ResponseMode::ServerStream)
                .map(|op| crate::FeatureUse {
                    feature: crate::Feature::ServerStreaming,
                    shape: op.id.clone(),
                    source: ShapeId::prelude("serverStream"),
                }),
        );
        self.out.requirements.sort();
    }
}

/// Shapes reached from HTTP operations, channel messages, service errors,
/// and explicit exports.
fn reached(service: &Service) -> BTreeSet<ShapeId> {
    crate::audience::reached(
        &service.shapes,
        service
            .operations
            .iter()
            .flat_map(|op| op.input.iter().chain(&op.output).chain(&op.errors))
            .chain(&service.errors)
            .chain(&service.export_roots)
            .chain(
                service
                    .channels
                    .iter()
                    .flat_map(crate::ir::Channel::message_roots),
            )
            .cloned(),
    )
}
