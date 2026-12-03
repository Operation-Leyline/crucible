use crate::direction::Direction;
use crate::{Renames, Report, Severity};
use crucible_ir::decimal::Decimal;
use crucible_ir::ir::{
    Bindings, Bounds, Constraints, Member, Operation, Service, Shape, SimpleKind, Structure,
};
use crucible_ir::validate::needs_not_found;
use crucible_ir::{Feature, ShapeId};
use serde_json::Number;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) struct Checker<'a> {
    pub(crate) old: &'a Service,
    pub(crate) new: &'a Service,
    pub(crate) external_old: Option<&'a Service>,
    /// The new model whole, when `new` is its client view: what the view
    /// left out is named as such.
    pub(crate) full_new: &'a Service,
    pub(crate) renames: &'a Renames,
    pub(crate) retypes: &'a BTreeMap<ShapeId, ShapeId>,
    pub(crate) severity: Severity,
    pub(crate) report: Report,
    pub(crate) seen: BTreeSet<(ShapeId, ShapeId, Direction, bool)>,
}

impl Checker<'_> {
    pub(crate) fn push(&mut self, rule: &str, id: &ShapeId, message: impl Into<String>) {
        self.report.push(rule, id, self.severity, message);
    }

    fn was_public(&self, owner: &ShapeId, name: &str) -> bool {
        self.external_old
            .and_then(|service| service.shape(owner))
            .is_some_and(|shape| shape.members().iter().any(|member| member.name == name))
    }

    pub(crate) fn wire(&mut self) {
        if self.old.id != self.new.id {
            self.push(
                "compatibility.service",
                &self.old.id.clone(),
                "service identity changed",
            );
        }
        if self.old.protocol != self.new.protocol
            || self.old.protocol_settings != self.new.protocol_settings
        {
            self.push(
                "compatibility.protocol",
                &self.old.id.clone(),
                "wire protocol or its settings changed",
            );
        }
        if !self
            .old
            .version_header()
            .eq_ignore_ascii_case(self.new.version_header())
        {
            self.push(
                "compatibility.protocol",
                &self.old.id.clone(),
                "the API release header name changed",
            );
        }
        if self.old.unversioned == crucible_ir::ir::UnversionedPolicy::Oldest
            && self.new.unversioned == crucible_ir::ir::UnversionedPolicy::Required
        {
            self.push(
                "compatibility.protocol",
                &self.old.id.clone(),
                "requests must now name an API release",
            );
        }
        for service in [self.old, self.new] {
            for usage in &service.requirements {
                if !matches!(
                    usage.feature,
                    Feature::GreedyLabels
                        | Feature::Clearable
                        | Feature::Sparse
                        | Feature::IntEnum
                        | Feature::BigInteger
                        | Feature::BigDecimal
                        | Feature::NonBlobPayload
                        | Feature::ErrorPayload
                        | Feature::MediaTypeHeaders
                        | Feature::ServerStreaming
                ) {
                    self.push(
                        "compatibility.unchecked",
                        &usage.shape,
                        format!("wire compatibility does not yet assess {}", usage.feature),
                    );
                }
            }
        }
        // Channel-only schemes do not affect HTTP operations.
        let changed_scheme = if self.old.channels.is_empty() && self.new.channels.is_empty() {
            self.old.auth_schemes != self.new.auth_schemes
        } else {
            self.old.auth.iter().chain(&self.new.auth).any(|scheme| {
                self.old.auth_schemes.get(scheme) != self.new.auth_schemes.get(scheme)
            })
        };
        for old_op in &self.old.operations {
            let Some(new_op) = self.new.operations.iter().find(|op| op.id == old_op.id) else {
                self.push(
                    "compatibility.operation",
                    &old_op.id,
                    "operation was removed or renamed",
                );
                continue;
            };
            if old_op.method != new_op.method
                || old_op.uri != new_op.uri
                || old_op.status != new_op.status
            {
                self.push(
                    "compatibility.http",
                    &old_op.id,
                    "HTTP method, URI pattern, or success status changed",
                );
            }
            if old_op.response_mode != new_op.response_mode {
                self.push(
                    "compatibility.operation",
                    &old_op.id,
                    "response cardinality changed between unary and streaming",
                );
            }
            if old_op.auth != new_op.auth || changed_scheme {
                self.push(
                    "compatibility.auth",
                    &old_op.id,
                    "authentication contract changed; assess existing credentials and callers",
                );
            }
            if old_op.paginated != new_op.paginated {
                self.push(
                    "compatibility.pagination",
                    &old_op.id,
                    "existing pagination contract changed",
                );
            }
            if old_op.idempotent && !new_op.idempotent
                || old_op.idempotency_token != new_op.idempotency_token
            {
                self.push(
                    "compatibility.operation",
                    &old_op.id,
                    "idempotency contract changed",
                );
            }
            if old_op.readonly && !new_op.readonly {
                self.push(
                    "compatibility.operation",
                    &old_op.id,
                    "readonly contract changed; existing clients may retry requests that now have side effects",
                );
            }
            self.root(
                &old_op.id,
                old_op.input.as_ref(),
                new_op.input.as_ref(),
                Direction::Input,
                &old_op.request,
                &new_op.request,
            );
            self.root(
                &old_op.id,
                old_op.output.as_ref(),
                new_op.output.as_ref(),
                Direction::Output,
                &old_op.response,
                &new_op.response,
            );
            let old_codes: BTreeSet<_> = old_op
                .errors
                .iter()
                .filter_map(|id| error_code(self.old, id))
                .collect();
            let attached = attached_not_found(old_op, new_op, self.old, self.new);
            for new_error in &new_op.errors {
                let Some(code) = error_code(self.new, new_error) else {
                    continue;
                };
                // The framework NotFound a new requirement brings is part of
                // the authorization change, reported as such.
                if attached && *new_error == self.new.not_found_error() {
                    continue;
                }
                if !old_codes.contains(&code) {
                    // A stream downgrade covers one declared terminal error.
                    // Give each addition its own selector so it cannot cover
                    // other newly reachable errors of the same operation.
                    let id = if old_op.response_mode == crucible_ir::ir::ResponseMode::ServerStream
                    {
                        old_op.id.with_member(new_error.name())
                    } else {
                        old_op.id.clone()
                    };
                    self.push(
                        "compatibility.error",
                        &id,
                        format!("new modelled error {code:?} can reach old clients"),
                    );
                }
            }
            for old_error in &old_op.errors {
                let old_info = error_info(self.old, old_error);
                let new_error = new_op
                    .errors
                    .iter()
                    .find(|id| error_code(self.new, id) == error_code(self.old, old_error));
                if let Some(new_error) = new_error {
                    let new_info = error_info(self.new, new_error);
                    if let (Some(a), Some(b)) = (old_info, new_info)
                        && (a.status != b.status
                            || a.fault != b.fault
                            || a.retryable != b.retryable
                            || a.payload != b.payload
                            || a.headers != b.headers
                            || a.timestamp_formats != b.timestamp_formats
                            || a.header_encodings != b.header_encodings)
                    {
                        self.push(
                            "compatibility.error",
                            old_error,
                            "error status, fault, retryability, or wire bindings changed",
                        );
                    }
                    self.shape(old_error, new_error, Direction::Output, None, None);
                }
            }
        }
    }

    pub(crate) fn channels_wire(&mut self) {
        use crucible_ir::ir::Requirements;

        for old in &self.old.channels {
            let Some(new) = self
                .new
                .channels
                .iter()
                .find(|channel| channel.id == old.id)
            else {
                self.push(
                    "compatibility.channel",
                    &old.id,
                    "channel was removed or renamed",
                );
                continue;
            };
            if old.path != new.path {
                self.push("compatibility.channel", &old.id, "channel path changed");
            }
            let was_public = self
                .external_old
                .is_some_and(|service| service.channels.iter().any(|channel| channel.id == old.id));
            if was_public {
                if new.internal {
                    self.push("compatibility.channel", &old.id, "channel became internal");
                } else {
                    for target in new.message_roots() {
                        if self.new.shape(target).is_some_and(Shape::internal) {
                            self.push(
                                "compatibility.channel",
                                &old.id,
                                format!("public channel message union {target} became internal"),
                            );
                        }
                    }
                }
            }
            let tightened_auth = !new.auth.is_empty()
                && (old.auth.is_empty()
                    || old.auth.iter().any(|scheme| {
                        !new.auth.contains(scheme)
                            || self.old.auth_schemes.get(scheme)
                                != self.new.auth_schemes.get(scheme)
                    }));
            if tightened_auth {
                self.push(
                    "compatibility.auth",
                    &old.id,
                    "channel connect now requires different credentials",
                );
            }
            let before = old.requirements.clauses();
            let added = new.requirements.clauses().iter().any(|clause| {
                !before
                    .iter()
                    .any(|previous| self.same_clause(previous, clause))
            });
            let hidden = |requirements: &Requirements| {
                matches!(
                    requirements,
                    Requirements::Internal | Requirements::Partial { .. }
                )
            };
            if added || hidden(&new.requirements) && !hidden(&old.requirements) {
                self.push(
                    "compatibility.authorization",
                    &old.id,
                    "channel connect gained a permission requirement",
                );
            }
            // Each channel has its own extensible envelope. The same union
            // can be an ordinary payload inside a different channel.
            self.seen.clear();
            let first = self.report.findings.len();
            self.shape(
                &old.client_message,
                &new.client_message,
                Direction::Input,
                None,
                None,
            );
            self.server_messages(&old.id, &old.server_message, &new.server_message);
            // HTTP migrations can account for an ordinary shape finding,
            // but their conversions never apply to a channel frame.
            for finding in &mut self.report.findings[first..] {
                finding.rule = "compatibility.channel-message".into();
                finding.message = format!("channel `{}`: {}", old.id.name(), finding.message);
            }
        }
    }

    fn server_messages(&mut self, channel: &ShapeId, old_id: &ShapeId, new_id: &ShapeId) {
        let (Some(Shape::Union(old)), Some(Shape::Union(new))) =
            (self.old.shape(old_id), self.new.shape(new_id))
        else {
            self.push(
                "compatibility.channel",
                channel,
                "channel server message union is missing",
            );
            return;
        };
        // This root is an extensible envelope. Its payloads still follow
        // the usual output compatibility rules, except that a recursive
        // reference to this union is covered by the same envelope check.
        self.seen
            .insert((old_id.clone(), new_id.clone(), Direction::Output, false));
        for member in &old.members {
            let id = old_id.with_member(&member.name);
            let Some(after) = new
                .member(&member.name)
                .filter(|after| !after.internal || !self.was_public(old_id, &member.name))
            else {
                self.push(
                    "compatibility.member",
                    &id,
                    "server message variant was removed",
                );
                continue;
            };
            if member.target != after.target || member.constraints != after.constraints {
                self.push(
                    "compatibility.channel",
                    &id,
                    "server message variant changed type or constraints",
                );
                continue;
            }
            self.member(&id, new_id, member, after, Direction::Output, None);
        }
    }

    fn root(
        &mut self,
        operation: &ShapeId,
        old: Option<&ShapeId>,
        new: Option<&ShapeId>,
        direction: Direction,
        old_bindings: &Bindings,
        new_bindings: &Bindings,
    ) {
        if old_bindings.payload != new_bindings.payload
            || old_bindings.header_encodings != new_bindings.header_encodings
        {
            self.push(
                "compatibility.bindings",
                operation,
                "payload or header encoding changed",
            );
        }
        match (old, new) {
            (Some(old), Some(new)) => self.shape(
                old,
                new,
                direction,
                Some((old_bindings, new_bindings)),
                None,
            ),
            (None, Some(new)) => {
                if direction == Direction::Input {
                    if let Some(Shape::Structure(shape)) = self.new.shape(new) {
                        for member in &shape.members {
                            if !member.optional_on_server() && member.default.is_none() {
                                self.push(
                                    "compatibility.required",
                                    &new.with_member(&member.name),
                                    "new input requires a member old callers do not send",
                                );
                            }
                        }
                    } else {
                        self.push(
                            "compatibility.type",
                            operation,
                            "operation now requires an input payload",
                        );
                    }
                }
            }
            (Some(_), None) => self.push(
                "compatibility.type",
                operation,
                "operation input or output was removed",
            ),
            (None, None) => {}
        }
    }

    fn shape(
        &mut self,
        old_id: &ShapeId,
        new_id: &ShapeId,
        direction: Direction,
        bindings: Option<(&Bindings, &Bindings)>,
        retyped_member: Option<&ShapeId>,
    ) {
        let (Some(old), Some(new)) = (self.old.shape(old_id), self.new.shape(new_id)) else {
            self.push("compatibility.type", old_id, "referenced type is missing");
            return;
        };
        let retyped_enum = retyped_member.filter(|_| {
            old_id != new_id
                && matches!(
                    (old, new),
                    (Shape::Enum(_), Shape::Enum(_)) | (Shape::IntEnum(_), Shape::IntEnum(_))
                )
        });
        // A whole-member conversion covers this use only. Compare any other
        // use of the same enum pair independently of the hooked member.
        if retyped_enum.is_none()
            && !self.seen.insert((
                old_id.clone(),
                new_id.clone(),
                direction,
                bindings.is_some(),
            ))
        {
            return;
        }
        let (enum_rule, enum_id) = retyped_enum.map_or(("compatibility.enum", old_id), |member| {
            ("compatibility.type", member)
        });
        match (old, new) {
            (Shape::Unit { .. }, Shape::Unit { .. }) => {}
            (Shape::Simple(a), Shape::Simple(b)) => {
                if a.kind != b.kind {
                    self.push("compatibility.type", old_id, "scalar type changed");
                }
                // Incoming members already carry effective constraints and timestamp
                // formats. Raw target traits may be overridden at every wire use.
            }
            (Shape::Enum(a), Shape::Enum(b)) => {
                let a = a.values.iter().map(|v| v.value.as_str()).collect();
                let b = b.values.iter().map(|v| v.value.as_str()).collect();
                self.values(enum_rule, enum_id, a, b, direction);
            }
            (Shape::IntEnum(a), Shape::IntEnum(b)) => {
                let a = a.values.iter().map(|v| v.value).collect();
                let b = b.values.iter().map(|v| v.value).collect();
                self.values(enum_rule, enum_id, a, b, direction);
            }
            (Shape::Structure(a), Shape::Structure(b)) => {
                if direction == Direction::Input && !a.strict && b.strict {
                    self.push(
                        "compatibility.constraints",
                        old_id,
                        "input now rejects unknown members",
                    );
                }
                self.members((old_id, new_id), a, b, direction, bindings, false)
            }
            (Shape::Union(a), Shape::Union(b)) => {
                self.members((old_id, new_id), a, b, direction, bindings, true)
            }
            (Shape::List(a), Shape::List(b)) => {
                if direction == Direction::Input && a.sparse && !b.sparse
                    || direction == Direction::Output && !a.sparse && b.sparse
                {
                    self.push(
                        "compatibility.nullability",
                        old_id,
                        "collection nullability changed incompatibly",
                    );
                }
                self.member(
                    &old_id.with_member("member"),
                    new_id,
                    &a.member,
                    &b.member,
                    direction,
                    None,
                );
            }
            (Shape::Map(a), Shape::Map(b)) => {
                if direction == Direction::Input && a.sparse && !b.sparse
                    || direction == Direction::Output && !a.sparse && b.sparse
                {
                    self.push(
                        "compatibility.nullability",
                        old_id,
                        "collection nullability changed incompatibly",
                    );
                }
                self.member(
                    &old_id.with_member("key"),
                    new_id,
                    &a.key,
                    &b.key,
                    direction,
                    None,
                );
                self.member(
                    &old_id.with_member("value"),
                    new_id,
                    &a.value,
                    &b.value,
                    direction,
                    None,
                );
            }
            _ => self.push("compatibility.type", old_id, "shape kind changed"),
        }
    }

    fn values<T: Ord>(
        &mut self,
        rule: &str,
        id: &ShapeId,
        old: BTreeSet<T>,
        new: BTreeSet<T>,
        direction: Direction,
    ) {
        if direction == Direction::Input && !old.is_subset(&new)
            || direction == Direction::Output && !new.is_subset(&old)
        {
            self.push(
                rule,
                id,
                "accepted input values were removed or possible output values were added",
            );
        }
    }

    fn members(
        &mut self,
        (id, new_id): (&ShapeId, &ShapeId),
        old: &Structure,
        new: &Structure,
        direction: Direction,
        bindings: Option<(&Bindings, &Bindings)>,
        union: bool,
    ) {
        for old_member in &old.members {
            let old_location = location(old_member, bindings.map(|b| b.0));
            // A renamed member is its new name's old self: compared with it,
            // so a change made along with the rename is still reported. The
            // rename decides before the wire location does, since a member
            // added under the old name now holds that location.
            let new_member = match self.renames.get(&(id.clone(), old_member.name.clone())) {
                Some((_, to)) => new.member(to),
                None => new
                    .members
                    .iter()
                    .find(|member| location(member, bindings.map(|b| b.1)) == old_location),
            };
            if (direction == Direction::Input || !union)
                && new_member
                    .is_none_or(|member| member.internal && self.was_public(id, &old_member.name))
            {
                // Input readers may reject unknown fields; removal cannot promise compatibility.
                self.push(
                    "compatibility.member",
                    &id.with_member(&old_member.name),
                    format!("member at {old_location:?} was removed or rebound"),
                );
            }
            if let Some(new_member) = new_member {
                self.member(
                    &id.with_member(&old_member.name),
                    new_id,
                    old_member,
                    new_member,
                    direction,
                    bindings,
                );
            }
        }
        for new_member in &new.members {
            let new_location = location(new_member, bindings.map(|b| b.1));
            // An old member that was renamed away no longer holds its
            // location: a member added there is new.
            if old.members.iter().any(|member| {
                location(member, bindings.map(|b| b.0)) == new_location
                    && !self
                        .renames
                        .contains_key(&(id.clone(), member.name.clone()))
            }) || self.renamed_to(id, new_member)
            {
                continue;
            }
            if union && direction == Direction::Output {
                self.push(
                    "compatibility.enum",
                    &id.with_member(&new_member.name),
                    "new output union variant can reach old clients",
                );
            } else if !union
                && direction == Direction::Input
                && !new_member.optional_on_server()
                && new_member.default.is_none()
            {
                self.push(
                    "compatibility.required",
                    &id.with_member(&new_member.name),
                    "new required input has no default for old callers",
                );
            }
        }
    }

    /// Whether `member` of the structure that was `old` is a renamed one,
    /// already compared under its old name.
    fn renamed_to(&self, old: &ShapeId, member: &Member) -> bool {
        self.renames
            .iter()
            .any(|((from, _), (_, to))| from == old && *to == member.name)
    }

    pub(crate) fn member(
        &mut self,
        id: &ShapeId,
        new_owner: &ShapeId,
        old: &Member,
        new: &Member,
        direction: Direction,
        bindings: Option<(&Bindings, &Bindings)>,
    ) {
        let old_optional = if direction == Direction::Input {
            old.optional_on_server()
        } else {
            old.optional_on_client()
        };
        let new_optional = if direction == Direction::Input {
            new.optional_on_server()
        } else {
            new.optional_on_client()
        };
        if direction == Direction::Input && old_optional && !new_optional && new.default.is_none()
            || direction == Direction::Output && !old_optional && new_optional
        {
            self.push(
                "compatibility.nullability",
                id,
                "input became mandatory or output lost its non-null guarantee",
            );
        }
        // Required/defaulted transitions already have presence/default findings.
        // For optional inputs, changing null from no-op to clear (or back) is
        // observable even though both versions accept the same JSON values.
        if direction == Direction::Input
            && old_optional
            && new_optional
            && old.clearable != new.clearable
        {
            self.push(
                "compatibility.clearable",
                id,
                if new.clearable {
                    "adding clearable makes JSON null clear a value it previously left unchanged"
                } else {
                    "removing clearable makes existing clear requests ignored or refused"
                },
            );
        }
        if old.wire_default != new.wire_default || old.default != new.default {
            self.push(
                "compatibility.default",
                id,
                "default changed; omission can now have different semantics",
            );
        }
        let old_timestamp = bindings
            .and_then(|b| b.0.timestamp_formats.get(&old.name))
            .copied()
            .unwrap_or_else(|| self.old.timestamp_format(old));
        let new_timestamp = bindings
            .and_then(|b| b.1.timestamp_formats.get(&new.name))
            .copied()
            .unwrap_or_else(|| self.new.timestamp_format(new));
        if old_timestamp != new_timestamp {
            self.push(
                "compatibility.timestamp",
                id,
                "effective timestamp wire format changed",
            );
        }
        let kind = match self.new.shape(&new.target) {
            Some(Shape::Simple(simple)) => Some(simple.kind),
            _ => None,
        };
        self.constraints(id, kind, &old.constraints, &new.constraints, direction);
        let retyped = self.retypes.get(id).is_some_and(|member| {
            member.root() == *new_owner && member.member() == Some(new.name.as_str())
        });
        self.shape(
            &old.target,
            &new.target,
            direction,
            None,
            retyped.then_some(id),
        );
    }

    fn constraints(
        &mut self,
        id: &ShapeId,
        kind: Option<SimpleKind>,
        old: &Constraints,
        new: &Constraints,
        direction: Direction,
    ) {
        let (accepted, produced) = if direction == Direction::Input {
            (new, old)
        } else {
            (old, new)
        };
        let length_break = match (&accepted.length, &produced.length) {
            (None, _) => false,
            (Some(a), Some(b)) => {
                a.min.is_some_and(|v| b.min.is_none_or(|w| w < v))
                    || a.max.is_some_and(|v| b.max.is_none_or(|w| w > v))
            }
            (Some(a), None) => a.min.is_some() || a.max.is_some(),
        };
        let range_break = match (&accepted.range, &produced.range) {
            (None, _) => false,
            (Some(a), Some(b)) => range_widened(kind, a, b),
            (Some(a), None) => a.min.is_some() || a.max.is_some(),
        };
        let pattern_break = old.pattern != new.pattern && accepted.pattern.is_some();
        let uniqueness_break = accepted.unique_items && !produced.unique_items;
        if length_break || range_break || pattern_break || uniqueness_break {
            self.push("compatibility.constraints", id, "constraints changed outside the previous contract (changed patterns require review)");
        }
    }

    pub(crate) fn sdk(&mut self) {
        if self.old.id != self.new.id || self.old.title != self.new.title {
            self.push(
                "compatibility.sdk",
                &self.old.id.clone(),
                "service identity or public client title changed",
            );
        }
        for old_op in &self.old.operations {
            let Some(new_op) = self.new.operations.iter().find(|op| op.id == old_op.id) else {
                let signed = self
                    .full_new
                    .operations
                    .iter()
                    .any(|op| op.id == old_op.id && op.sender.is_some());
                self.push(
                    "compatibility.sdk",
                    &old_op.id,
                    if signed {
                        "operation is now sender-signed (`@sender`); client SDKs drop it"
                    } else {
                        "public operation symbol was removed"
                    },
                );
                continue;
            };
            let mut errors = new_op.errors.clone();
            if attached_not_found(old_op, new_op, self.old, self.new) {
                let not_found = self.new.not_found_error();
                errors.retain(|e| *e != not_found);
            }
            if old_op.input != new_op.input
                || old_op.output != new_op.output
                || old_op.response_mode != new_op.response_mode
                || old_op.errors != errors
            {
                self.push(
                    "compatibility.sdk",
                    &old_op.id,
                    "operation's public input, output, response mode, or error types changed",
                );
            }
        }
        let old_channel_only = crucible_ir::channel_only_shapes(self.old);
        let new_channel_only = crucible_ir::channel_only_shapes(self.new);
        for (id, old) in &self.old.shapes {
            if id.is_prelude() || old_channel_only.contains(id) {
                continue;
            }
            let Some(new) = self
                .new
                .shape(id)
                .filter(|_| !new_channel_only.contains(id))
            else {
                self.push(
                    "compatibility.sdk",
                    id,
                    if new_channel_only.contains(id) {
                        "type is now reached only through channels, which do not generate SDK models"
                    } else if self.full_new.shape(id).is_some() {
                        "type is now reached only by sender-signed operations (`@sender`); client SDKs drop it"
                    } else {
                        "public type symbol was removed or renamed"
                    },
                );
                continue;
            };
            if std::mem::discriminant(old) != std::mem::discriminant(new) {
                self.push("compatibility.sdk", id, "public type kind changed");
            }
            match (old, new) {
                (Shape::Structure(a), Shape::Structure(b)) | (Shape::Union(a), Shape::Union(b)) => {
                    for member in a.members.iter().filter(|member| !member.internal) {
                        match b.member(&member.name) {
                            Some(new)
                                if member.target == new.target
                                    && member.optional_on_client() == new.optional_on_client()
                                    && !(new.internal && self.was_public(id, &member.name)) =>
                            {
                                if member.clearable && !new.clearable {
                                    self.push(
                                        "compatibility.sdk",
                                        &id.with_member(&member.name),
                                        "clearable input lost its public clear method and nullable input type",
                                    );
                                }
                            }
                            _ => self.push(
                                "compatibility.sdk",
                                &id.with_member(&member.name),
                                "public member was removed or its type/nullability changed",
                            ),
                        }
                    }
                    // A structure member that is optional (no `required`, no
                    // default) and comes after every member the structure
                    // had is an addition no generated client turns into a
                    // source break: builders, keyword and named arguments
                    // and trailing optional parameters all accept it. Any
                    // other new member can: a required or defaulted one is
                    // a new constructor argument in most languages, one in
                    // the middle shifts positional ones (C, C++, PHP, R),
                    // and a union arm breaks exhaustive matches. An error
                    // structure is excluded: C++ and PHP put its metadata
                    // parameter after the members, so any new member shifts it.
                    let last_old = b.members.iter().rposition(|member| {
                        !member.internal && a.member(&member.name).is_some_and(|old| !old.internal)
                    });
                    let structure = matches!(new, Shape::Structure(s) if s.error.is_none());
                    for (index, member) in b.members.iter().enumerate() {
                        if member.internal || a.member(&member.name).is_some() {
                            continue;
                        }
                        let appended = last_old.is_none_or(|last| index > last);
                        if structure && appended && member.optional_on_server() {
                            continue;
                        }
                        self.push(
                            "compatibility.sdk",
                            &id.with_member(&member.name),
                            if structure && member.optional_on_server() {
                                "new optional member before an existing one can shift positional construction APIs; add it after them"
                            } else {
                                "new public member can change construction or exhaustive matching APIs"
                            },
                        );
                    }
                }
                (Shape::Enum(a), Shape::Enum(b)) => {
                    for value in &a.values {
                        if !b
                            .values
                            .iter()
                            .any(|new| new.name == value.name && new.value == value.value)
                        {
                            self.push(
                                "compatibility.sdk",
                                &id.with_member(&value.name),
                                "public enum symbol was removed or its value changed",
                            );
                        }
                    }
                    if b.values
                        .iter()
                        .any(|value| !a.values.iter().any(|old| old.name == value.name))
                    {
                        self.push(
                            "compatibility.sdk",
                            id,
                            "new public enum variants can break exhaustive matching",
                        );
                    }
                }
                (Shape::IntEnum(a), Shape::IntEnum(b)) => {
                    for value in &a.values {
                        if !b
                            .values
                            .iter()
                            .any(|new| new.name == value.name && new.value == value.value)
                        {
                            self.push(
                                "compatibility.sdk",
                                &id.with_member(&value.name),
                                "public enum symbol was removed or its value changed",
                            );
                        }
                    }
                    if b.values
                        .iter()
                        .any(|value| !a.values.iter().any(|old| old.name == value.name))
                    {
                        self.push(
                            "compatibility.sdk",
                            id,
                            "new public enum variants can break exhaustive matching",
                        );
                    }
                }
                (Shape::Simple(a), Shape::Simple(b)) if a.kind != b.kind => {
                    self.push("compatibility.sdk", id, "public scalar type changed")
                }
                (Shape::List(a), Shape::List(b))
                    if a.member.target != b.member.target || a.sparse != b.sparse =>
                {
                    self.push("compatibility.sdk", id, "public collection type changed")
                }
                (Shape::Map(a), Shape::Map(b))
                    if a.key.target != b.key.target
                        || a.value.target != b.value.target
                        || a.sparse != b.sparse =>
                {
                    self.push("compatibility.sdk", id, "public map type changed")
                }
                _ => {}
            }
        }
    }
}

/// Whether `produced` admits a value `accepted` refuses, with bounds as the
/// generated server compares them: an integer kind against the integers
/// its bounds admit, a `float` or `double` in IEEE arithmetic, and
/// everything else exactly. So `..10.5` to `..10` on an integer, or `0.3`
/// to `0.29999999999999999999` on a `double`, changes nothing, while the
/// same change on a `bigDecimal` tightens it.
fn range_widened(
    kind: Option<SimpleKind>,
    accepted: &Bounds<Number>,
    produced: &Bounds<Number>,
) -> bool {
    fn widened<T: PartialOrd>(
        (accepted_min, accepted_max): (Option<T>, Option<T>),
        (produced_min, produced_max): (Option<T>, Option<T>),
    ) -> bool {
        accepted_min
            .as_ref()
            .is_some_and(|a| produced_min.as_ref().is_none_or(|p| p < a))
            || accepted_max
                .as_ref()
                .is_some_and(|a| produced_max.as_ref().is_none_or(|p| p > a))
    }
    match kind {
        Some(SimpleKind::Byte | SimpleKind::Short | SimpleKind::Integer | SimpleKind::Long) => {
            widened(accepted.integer_bounds(), produced.integer_bounds())
        }
        // The server narrows a `float`'s bounds to `f32`.
        Some(SimpleKind::Float) => {
            let narrow = |(min, max): (Option<f64>, Option<f64>)| {
                (min.map(|m| m as f32), max.map(|m| m as f32))
            };
            widened(
                narrow(accepted.float_bounds()),
                narrow(produced.float_bounds()),
            )
        }
        Some(SimpleKind::Double) => widened(accepted.float_bounds(), produced.float_bounds()),
        _ => {
            let exact = |bounds: &Bounds<Number>| {
                (
                    bounds.min.as_ref().and_then(Decimal::parse),
                    bounds.max.as_ref().and_then(Decimal::parse),
                )
            };
            widened(exact(accepted), exact(produced))
        }
    }
}

fn error_info<'a>(service: &'a Service, id: &ShapeId) -> Option<&'a crucible_ir::ir::ErrorInfo> {
    match service.shape(id) {
        Some(Shape::Structure(shape)) => shape.error.as_ref(),
        _ => None,
    }
}

/// The released operation gained the service's not-found error
/// (`crucible.errors#NotFoundException`, or the one the service designates)
/// because a requirement now attaches it (docs/permissions.md check 17):
/// that is the `compatibility.authorization` change, not a new error. An
/// operation that already had something to hide and now answers another
/// not-found error (the service designated its own) has a new error.
fn attached_not_found(
    old: &Operation,
    new: &Operation,
    old_service: &Service,
    service: &Service,
) -> bool {
    let id = service.not_found_error();
    !old.errors.contains(&id)
        && new.errors.contains(&id)
        && needs_not_found(&new.requirements, &service.permissions)
        && !needs_not_found(&old.requirements, &old_service.permissions)
}

fn error_code<'a>(service: &'a Service, id: &ShapeId) -> Option<&'a str> {
    error_info(service, id).map(|info| info.wire_code.as_str())
}

fn location(member: &Member, bindings: Option<&Bindings>) -> String {
    if let Some(bindings) = bindings {
        if bindings.labels.contains(&member.name) {
            return format!("label:{}", member.name);
        }
        if let Some(binding) = bindings.query.iter().find(|b| b.member == member.name) {
            return format!("query:{}", binding.name);
        }
        if let Some(binding) = bindings.headers.iter().find(|b| b.member == member.name) {
            return format!("header:{}", binding.name.to_ascii_lowercase());
        }
        if bindings
            .payload
            .as_ref()
            .is_some_and(|payload| payload.member == member.name)
        {
            return "payload".into();
        }
    }
    format!("body:{}", member.name)
}
