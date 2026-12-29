use std::collections::{BTreeMap, BTreeSet};

use crucible_ir::ir::{
    Binding, Bindings, ErrorInfo, Fault, HeaderEncoding, Member as IrMember, Payload, PayloadKind,
    Retryable, Shape, SimpleKind, TimestampFormat,
};
use crucible_ir::{Feature, ShapeId};
use serde_json::{Map as JsonMap, Value as Json};

use super::constraints::On;
use super::{Annotations, Lowerer, MemberContext, Site, builtin};
use crate::ast::{Key, Member, Value};
use crate::compile::FileDiagnostic;
use crate::diagnostic::Diagnostic;
use crate::span::Span;

impl<'a> Lowerer<'a> {
    /// Bindings carry a member in a part of an HTTP message, so each one is
    /// valid only where that part exists, and a member has at most one.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn check_member_bindings(
        &mut self,
        file: usize,
        member: &Member,
        name: &str,
        name_span: Span,
        required: bool,
        target: &ShapeId,
        annotations: &Annotations,
        context: MemberContext<'_>,
    ) {
        let at = |binding: &str| {
            member
                .annotations
                .iter()
                .find(|a| a.name.name == binding)
                .map_or(name_span, |a| a.span)
        };
        if annotations.traits.contains_key(&builtin("errorReason")) {
            if context.site != Site::Error {
                self.error(
                    file,
                    at("errorReason"),
                    "`@errorReason` designates a member of an error only",
                );
            }
            if !matches!(self.shapes.get(target), Some(Shape::Enum(_))) {
                self.error(
                    file,
                    at("errorReason"),
                    "`@errorReason` requires a string enum target",
                );
            }
        }
        let bindings: Vec<&str> = [
            ("query", annotations.query.is_some()),
            ("header", annotations.header.is_some()),
            ("payload", annotations.payload),
        ]
        .into_iter()
        .filter_map(|(binding, set)| set.then_some(binding))
        .collect();
        if let [first, second, ..] = bindings.as_slice() {
            self.error(
                file,
                at(second),
                format!("`{name}` is bound once: `@{first}` and `@{second}` cannot both apply"),
            );
        }
        let ignored = if context.included {
            format!(
                "`{}` includes it, where it would be ignored",
                context.owner.name()
            )
        } else {
            "here it would be ignored".to_owned()
        };
        for binding in &bindings {
            let allowed = match (context.site, *binding) {
                (Site::Input, _) => true,
                (Site::Output | Site::Error, "query") => false,
                (Site::Output | Site::Error, _) => true,
                (Site::Nested | Site::Structure, _) => false,
            };
            if !allowed {
                let place = if *binding == "query" {
                    "an operation input"
                } else {
                    "an operation input, output or error"
                };
                self.misplaced(
                    file,
                    at(binding),
                    format!("`@{binding}` binds a member of {place}; {ignored}"),
                    context,
                );
            }
        }
        if annotations.token {
            if context.site != Site::Input {
                self.misplaced(
                    file,
                    at("token"),
                    format!("`@token` marks an operation input member; {ignored}"),
                    context,
                );
            }
            if required {
                self.error(
                    file,
                    name_span,
                    format!("the idempotency token `{name}` is optional (`{name}?`): a client fills it when absent"),
                );
            }
            if self.on_shape(target) != On::Text {
                self.error(file, name_span, "an idempotency token is a string");
            }
        }
    }

    /// A binding where its part of the message does not exist. In a declared
    /// structure it waits until the package is lowered: it is an error only if
    /// something uses the structure as a type (`Site::Structure`).
    pub(super) fn misplaced(
        &mut self,
        file: usize,
        span: Span,
        message: String,
        context: MemberContext<'_>,
    ) {
        let problem = FileDiagnostic {
            file: Some(file),
            diagnostic: Diagnostic::new(span, message),
        };
        if context.site == Site::Structure {
            self.unplaced
                .entry(context.owner.clone())
                .or_default()
                .push(problem);
        } else {
            self.diagnostics.push(problem);
        }
    }

    /// Reports the binding problems of the declared structures something
    /// uses as a type: a member's, a collection's, a metadata value's or a
    /// resource entry's. A structure nothing uses that way is a bundle of
    /// members for `include`, and its bindings were judged where it was
    /// included (decision 40).
    pub(super) fn report_unplaced(&mut self) {
        let mut used = self.named_types.clone();
        for shape in self.shapes.values().chain(self.meta_shapes.values()) {
            match shape {
                Shape::Structure(s) | Shape::Union(s) => {
                    used.extend(s.members.iter().map(|m| m.target.clone()));
                }
                Shape::List(list) => {
                    used.insert(list.member.target.clone());
                }
                Shape::Map(map) => {
                    used.insert(map.key.target.clone());
                    used.insert(map.value.target.clone());
                }
                _ => {}
            }
        }
        for (owner, problems) in std::mem::take(&mut self.unplaced) {
            if used.contains(&owner) {
                self.diagnostics.extend(problems);
            }
        }
    }
}

impl<'a> Lowerer<'a> {
    pub(super) fn bindings(
        &mut self,
        owner: &ShapeId,
        members: &[IrMember],
        request: bool,
    ) -> Bindings {
        let mut bindings = Bindings::default();
        for member in members {
            let traits = &member.traits;
            let string = |name: &str| {
                traits
                    .get(&builtin(name))
                    .and_then(Json::as_str)
                    .map(str::to_owned)
            };
            if traits.contains_key(&builtin("httpPayload")) {
                if bindings.payload.is_some() {
                    self.error_at(
                        &owner.with_member(&member.name),
                        "only one member may be the payload",
                    );
                } else {
                    bindings.payload = self.payload(owner, member);
                }
            } else if request && traits.contains_key(&builtin("httpLabel")) {
                bindings.labels.push(member.name.clone());
            } else if let Some(parameter) = string("httpQuery").filter(|_| request) {
                bindings.query.push(Binding {
                    member: member.name.clone(),
                    name: parameter,
                });
            } else if let Some(header) = string("httpHeader") {
                bindings.headers.push(Binding {
                    member: member.name.clone(),
                    name: header,
                });
            } else {
                bindings.body.push(member.name.clone());
            }
        }
        // Duplicate names, binding targets and a payload beside body members
        // are checked by crucible_ir::validate.
        self.header_encodings(owner, members, &mut bindings);
        self.binding_timestamp_formats(members, &mut bindings);
        bindings
    }

    pub(super) fn payload(&mut self, owner: &ShapeId, member: &IrMember) -> Option<Payload> {
        let (kind, traits) = match self.shapes.get(&member.target) {
            Some(Shape::Simple(s)) => match s.kind {
                SimpleKind::Blob => (PayloadKind::Blob, &s.traits),
                SimpleKind::String => (PayloadKind::String, &s.traits),
                SimpleKind::Document => (PayloadKind::Document, &s.traits),
                _ => {
                    self.error_at(
                        &owner.with_member(&member.name),
                        "a payload is a blob, string, structure, union or document",
                    );
                    return None;
                }
            },
            Some(Shape::Enum(e)) => (PayloadKind::String, &e.traits),
            Some(Shape::Structure(s) | Shape::Union(s)) => (PayloadKind::Document, &s.traits),
            _ => {
                self.error_at(
                    &owner.with_member(&member.name),
                    "a payload is a blob, string, structure, union or document",
                );
                return None;
            }
        };
        let media_type = traits
            .get(&builtin("mediaType"))
            .and_then(Json::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| {
                match kind {
                    PayloadKind::Blob => "application/octet-stream",
                    PayloadKind::String => "text/plain",
                    PayloadKind::Document => "application/json",
                }
                .to_owned()
            });
        if member.clearable && kind != PayloadKind::Document {
            self.error_at(
                &owner.with_member(&member.name),
                "`clearable` does not apply to a raw `@payload` member",
            );
        }
        if kind != PayloadKind::Blob {
            self.require(
                &owner.with_member(&member.name),
                Feature::NonBlobPayload,
                builtin("httpPayload"),
            );
        }
        Some(Payload {
            kind,
            member: member.name.clone(),
            media_type,
        })
    }

    fn header_encodings(&mut self, owner: &ShapeId, members: &[IrMember], bindings: &mut Bindings) {
        for binding in &bindings.headers {
            let Some(member) = members.iter().find(|m| m.name == binding.member) else {
                continue;
            };
            let mut target = self.shapes.get(&member.target);
            if let Some(Shape::List(list)) = target {
                target = self.shapes.get(&list.member.target);
            }
            let media = match target {
                Some(Shape::Simple(s)) if s.kind == SimpleKind::String => {
                    s.traits.contains_key(&builtin("mediaType"))
                }
                Some(Shape::Enum(e)) => e.traits.contains_key(&builtin("mediaType")),
                _ => false,
            };
            if media {
                self.require(
                    &owner.with_member(&binding.member),
                    Feature::MediaTypeHeaders,
                    builtin("mediaType"),
                );
                bindings
                    .header_encodings
                    .insert(binding.member.clone(), HeaderEncoding::Base64);
            }
        }
    }

    fn binding_timestamp_formats(&self, members: &[IrMember], bindings: &mut Bindings) {
        let bound = bindings
            .headers
            .iter()
            .map(|b| (b.member.clone(), true))
            .chain(bindings.query.iter().map(|b| (b.member.clone(), false)))
            .chain(bindings.labels.iter().map(|name| (name.clone(), false)))
            .collect::<Vec<_>>();
        for (name, header) in bound {
            let Some(member) = members.iter().find(|m| m.name == name) else {
                continue;
            };
            let mut own = member.timestamp_format;
            let mut target = self.shapes.get(&member.target);
            if let Some(Shape::List(list)) = target {
                own = list.member.timestamp_format;
                target = self.shapes.get(&list.member.target);
            }
            let Some(Shape::Simple(simple)) = target else {
                continue;
            };
            if simple.kind != SimpleKind::Timestamp {
                continue;
            }
            let explicit = own.or(simple.timestamp_format);
            let document = explicit.unwrap_or_else(|| self.protocol.timestamp_format(false));
            let binding = explicit.unwrap_or_else(|| {
                if header {
                    self.protocol.timestamp_format(true)
                } else {
                    TimestampFormat::DateTime
                }
            });
            if binding != document {
                bindings.timestamp_formats.insert(name, binding);
            }
        }
    }

    pub(super) fn error_info(
        &mut self,
        id: &ShapeId,
        members: &[IrMember],
        fault: Fault,
        status: u16,
        retryable: Option<Retryable>,
    ) -> ErrorInfo {
        for member in members {
            if member.traits.contains_key(&builtin("httpPayload")) {
                self.require(
                    &id.with_member(&member.name),
                    Feature::ErrorPayload,
                    builtin("httpPayload"),
                );
            }
        }
        let bindings = self.bindings(id, members, false);
        let reasons: Vec<_> = members
            .iter()
            .filter(|member| member.traits.contains_key(&builtin("errorReason")))
            .collect();
        if reasons.len() > 1 {
            self.error_at(id, "an error designates at most one `@errorReason` member");
        }
        ErrorInfo {
            reason_member: reasons.first().map(|member| member.name.clone()),
            protocol_headers: self.protocol.response_headers(&bindings, true),
            body_discriminator: Some(id.name().to_owned()),
            discriminator_header: self.protocol.error_header().map(str::to_owned),
            timestamp_formats: bindings.timestamp_formats,
            wire_code: id.name().to_owned(),
            payload: bindings.payload,
            header_encodings: bindings.header_encodings,
            fault,
            status,
            retryable,
            retryable_reasons: None,
            headers: bindings.headers,
        }
    }

    pub(super) fn retryable_reasons(
        &mut self,
        file: usize,
        members: &[IrMember],
        info: &ErrorInfo,
        reasons: &[crate::ast::Ident],
        span: Span,
        throttling: bool,
    ) -> Option<crucible_ir::ir::RetryableReasons> {
        if reasons.is_empty() {
            self.error(
                file,
                span,
                "`retryable reasons` must list at least one enum variant",
            );
        }
        let target = info
            .reason_member
            .as_ref()
            .and_then(|name| members.iter().find(|member| &member.name == name));
        let Some(target) = target else {
            self.error(
                file,
                span,
                "`retryable reasons` requires an `@errorReason` member",
            );
            return None;
        };
        let Some(Shape::Enum(enumeration)) = self.shapes.get(&target.target) else {
            return None;
        };
        let variants: BTreeMap<_, _> = enumeration
            .values
            .iter()
            .map(|value| (value.name.clone(), value.value.clone()))
            .collect();
        let mut values = BTreeSet::new();
        let mut names = BTreeSet::new();
        for reason in reasons {
            if !names.insert(&reason.name) {
                self.error(
                    file,
                    reason.span,
                    format!("duplicate retryable reason `{}`", reason.name),
                );
            } else if let Some(value) = variants.get(&reason.name) {
                values.insert(value.clone());
            } else {
                self.error(
                    file,
                    reason.span,
                    format!("unknown retryable reason `{}`", reason.name),
                );
            }
        }
        (!values.is_empty()).then_some(crucible_ir::ir::RetryableReasons { values, throttling })
    }

    /// `paginated(inputToken: a, outputToken: b, items: c, pageSize: d)`:
    /// each key known and given once.
    pub(super) fn pagination_args(
        &mut self,
        file: usize,
        args: &[crate::ast::Arg],
    ) -> JsonMap<String, Json> {
        let mut out = JsonMap::new();
        for arg in args {
            match (&arg.key, &arg.value) {
                (Some(Key::Name(key)), Value::Ident(member)) => {
                    if !matches!(
                        key.name.as_str(),
                        "inputToken" | "outputToken" | "items" | "pageSize"
                    ) {
                        self.error(
                            file,
                            key.span,
                            format!(
                                "`{}` is not a pagination key; the keys are inputToken, outputToken, items and pageSize",
                                key.name
                            ),
                        );
                    } else if out
                        .insert(key.name.clone(), Json::String(member.name.clone()))
                        .is_some()
                    {
                        self.error(file, key.span, format!("`{}` is given twice", key.name));
                    }
                }
                _ => self.error(
                    file,
                    arg.value.span(),
                    "`paginated` takes `inputToken:`, `outputToken:`, `items:` and `pageSize:` member names",
                ),
            }
        }
        out
    }
}
