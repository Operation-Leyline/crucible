use std::collections::BTreeSet;

use crucible_ir::ir::{
    Bindings, Example as IrExample, ExampleError, Operation as IrOperation, Paginated, Segment,
    Shape, Uri,
};
use crucible_ir::{Feature, ShapeId};
use serde_json::{Map as JsonMap, Value as Json};

use super::{BodySource, DeclRef, Lowerer, Position, builtin};
use crate::ast::{BodyKind, Decl, ExamplePart, Ident, MemberKind, OpEntry};
use crate::span::Span;

impl<'a> Lowerer<'a> {
    fn uri(&mut self, file: usize, span: Span, pattern: &str) -> Uri {
        let (path, query) = pattern.split_once('?').unwrap_or((pattern, ""));
        if !path.starts_with('/') {
            self.error(file, span, "a URI starts with `/`");
        }
        if path.contains("//") {
            self.error(file, span, "a URI has no empty path segments");
        }
        if query.contains(['{', '}']) {
            self.error(
                file,
                span,
                "the query string of a URI cannot contain labels",
            );
        }
        let mut segments = Vec::new();
        let mut greedy_labels = Vec::new();
        for part in path.split('/').filter(|part| !part.is_empty()) {
            let label = part.strip_prefix('{').and_then(|p| p.strip_suffix('}'));
            if let Some(label) = label {
                let name = label.strip_suffix('+').unwrap_or(label);
                if name.is_empty() {
                    self.error(
                        file,
                        span,
                        "`{}` is an empty URI label: name the member it binds",
                    );
                    continue;
                }
                if name.contains(['{', '}']) {
                    self.error(
                        file,
                        span,
                        format!("URI segment `{part}` holds more than one label; a segment is one label or literal text"),
                    );
                    continue;
                }
                if !name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                    || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                {
                    self.error(
                        file,
                        span,
                        format!(
                            "URI label `{{{name}}}` must name a member, which is an identifier"
                        ),
                    );
                    continue;
                }
            }
            match label {
                Some(label) if label.ends_with('+') => {
                    let label = label.trim_end_matches('+').to_owned();
                    greedy_labels.push(label.clone());
                    segments.push(Segment::Label(label));
                }
                Some(label) => segments.push(Segment::Label(label.to_owned())),
                None if part.contains(['{', '}']) => self.error(
                    file,
                    span,
                    format!("URI segment `{part}` mixes a label with literal text"),
                ),
                None => segments.push(Segment::Literal(part.to_owned())),
            }
        }
        let mut seen = BTreeSet::new();
        for segment in &segments {
            if let Segment::Label(name) = segment
                && !seen.insert(name.clone())
            {
                self.error(file, span, format!("URI label {{{name}}} appears twice"));
            }
        }
        if greedy_labels.len() > 1 {
            self.error(file, span, "a URI has at most one greedy label");
        }
        let query = query
            .split('&')
            .filter(|pair| !pair.is_empty())
            .map(|pair| match pair.split_once('=') {
                Some((key, value)) => (key.to_owned(), Some(value.to_owned())),
                None => (pair.to_owned(), None),
            })
            .collect();
        Uri {
            segments,
            query,
            greedy_labels,
        }
    }

    pub(super) fn operation(
        &mut self,
        decl: DeclRef<'a>,
        service_errors: &[ShapeId],
        default_pagination: &JsonMap<String, Json>,
        default_auth: &[ShapeId],
    ) -> Option<IrOperation> {
        let file = decl.file;
        let item = decl.item;
        let Decl::Operation(operation) = &item.decl else {
            return None;
        };
        let id = self.ref_id(&operation.name.name);
        self.locate(id.clone(), file, item.span);
        let mut modifiers = self.modifiers(
            file,
            item,
            &["readonly", "idempotent", "anonymous", "public", "internal"],
        );
        // `public` is the deprecated spelling of `anonymous` (the parser
        // warns): it said "takes no credential", which read as the opposite
        // of `internal`.
        if modifiers.remove("public") {
            modifiers.insert("anonymous".to_owned());
        }
        let annotations = self.annotations(
            file,
            &item.annotations,
            &item.modifiers,
            Position::Operation,
        );
        let mut traits = annotations.traits;

        let mut http = None;
        let mut input = None;
        let mut output = None;
        let mut own_errors = Vec::new();
        let mut pagination = None;
        let mut examples = Vec::new();
        for entry in &operation.entries {
            match entry {
                OpEntry::Http(h) => {
                    if http.replace(h).is_some() {
                        self.error(file, h.span, "an operation has one `http` clause");
                    }
                }
                OpEntry::Body(body) => {
                    let slot = match body.kind {
                        BodyKind::Input => &mut input,
                        BodyKind::Output => &mut output,
                    };
                    if slot.replace(body).is_some() {
                        self.error(file, body.span, "an operation has one input and one output");
                    }
                }
                OpEntry::Errors(errors, _) => {
                    for error in errors {
                        if own_errors.iter().any(|e: &&Ident| e.name == error.name) {
                            self.error(
                                file,
                                error.span,
                                format!("`{}` is listed twice", error.name),
                            );
                        } else {
                            own_errors.push(error);
                        }
                    }
                }
                OpEntry::Call(call) if call.name.name == "paginated" => {
                    if pagination.replace(call).is_some() {
                        self.error(file, call.span, "an operation has one `paginated` clause");
                    }
                }
                OpEntry::Call(call) => self.error(
                    file,
                    call.name.span,
                    format!("unknown clause `{}`", call.name.name),
                ),
                OpEntry::Example(example) => examples.push(example),
                // Lowered with the service's permissions, below.
                OpEntry::Requirement(_) | OpEntry::Assigns(_) => {}
            }
        }

        let Some(http) = http else {
            self.error(
                file,
                operation.name.span,
                "an operation served over HTTP needs an `http METHOD \"/uri\"` clause",
            );
            // Still check what the operation declares, so one run lists
            // every problem.
            if input.is_some() {
                self.visit(&self.id(&self.naming.input(&operation.name.name)));
            }
            if let Some(output) = output {
                if let Some(stream) = &output.stream {
                    if let Some(id) = self.resolve_type(file, stream) {
                        self.visit(&id);
                    }
                } else {
                    self.visit(&self.id(&self.naming.output(&operation.name.name)));
                }
            }
            for error in own_errors {
                match self.decl(&error.name).map(|d| &d.item.decl) {
                    Some(Decl::Error(_)) => self.visit(&self.ref_id(&error.name)),
                    _ => self.error(
                        file,
                        error.span,
                        format!("`{}` is not an error", error.name),
                    ),
                }
            }
            return None;
        };
        let method = http.method.name.clone();
        if !matches!(
            method.as_str(),
            "GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE" | "OPTIONS"
        ) {
            self.error(
                file,
                http.method.span,
                format!("unknown HTTP method `{method}`"),
            );
        }
        let uri = self.uri(file, http.uri.span, &http.uri.value);
        if !uri.greedy_labels.is_empty() {
            self.require(&id, Feature::GreedyLabels, builtin("http"));
        }
        let status = match &http.status {
            None => 200,
            Some(literal) => match literal.text.parse::<u16>() {
                Ok(code) if (200..=299).contains(&code) => code,
                _ => {
                    self.error(
                        file,
                        literal.span,
                        "a success status is a 2xx HTTP status code",
                    );
                    200
                }
            },
        };
        let mut http_trait = JsonMap::new();
        http_trait.insert("method".into(), Json::String(method.clone()));
        http_trait.insert("uri".into(), Json::String(http.uri.value.clone()));
        if http.status.is_some() {
            http_trait.insert("code".into(), Json::Number(status.into()));
        }
        traits.insert(builtin("http"), Json::Object(http_trait));

        let (role, resource) = match &operation.attachment {
            Some(attachment) => {
                self.check_role(file, operation, attachment, input, &modifiers);
                match self.decl(&attachment.resource.name).map(|d| &d.item.decl) {
                    Some(Decl::Resource(_)) => {}
                    _ => self.error(
                        file,
                        attachment.resource.span,
                        format!("`{}` is not a resource", attachment.resource.name),
                    ),
                }
                (
                    Some(attachment.role.name.as_str()),
                    Some(self.ref_id(&attachment.resource.name)),
                )
            }
            None => (None, None),
        };

        let input_id = input.map(|_| self.id(&self.naming.input(&operation.name.name)));
        let stream = output.and_then(|body| body.stream.as_ref());
        let response_mode = if stream.is_some() {
            self.require(&id, Feature::ServerStreaming, builtin("serverStream"));
            if method.as_str() == "HEAD" || matches!(status, 204 | 205) {
                self.error(
                    file,
                    operation.name.span,
                    "a response stream needs an HTTP method and status that carry a body",
                );
            }
            crucible_ir::ir::ResponseMode::ServerStream
        } else {
            crucible_ir::ir::ResponseMode::Unary
        };
        if let Some(input) = input
            && input.stream.is_some()
        {
            self.error(
                file,
                input.span,
                "request streaming is not supported; use `output stream Type`",
            );
        }
        let output_id = match stream {
            Some(name) => self.resolve_type(file, name),
            None => output.map(|_| self.id(&self.naming.output(&operation.name.name))),
        };
        let uri_labels: Vec<String> = uri.labels().map(str::to_owned).collect();
        if let Some(input_id) = &input_id {
            self.visit(input_id);
        }
        if let Some(output_id) = &output_id {
            self.visit(output_id);
            if let Some(stream) = stream
                && !matches!(
                    self.shapes.get(output_id),
                    Some(Shape::Structure(s)) if s.error.is_none()
                )
                && !matches!(self.shapes.get(output_id), Some(Shape::Union(_)))
            {
                self.error(file, stream.span, "a response stream item must be a structure or union without error metadata; wrap scalar or collection values in a named event, and use terminal errors for error declarations");
            }
        }
        let input_members = input_id
            .as_ref()
            .and_then(|id| match self.shapes.get(id) {
                Some(Shape::Structure(s)) => Some(s.members.clone()),
                _ => None,
            })
            .unwrap_or_default();
        let output_members = output_id
            .as_ref()
            .and_then(|id| match self.shapes.get(id) {
                Some(Shape::Structure(s)) => Some(s.members.clone()),
                _ => None,
            })
            .unwrap_or_default();
        let request = match &input_id {
            Some(input_id) => self.bindings(input_id, &input_members, true),
            None => Bindings::default(),
        };
        let response = match &output_id {
            _ if stream.is_some() => Bindings::default(),
            Some(output_id) => self.bindings(output_id, &output_members, false),
            None => Bindings::default(),
        };
        // A member the source declares but lowering dropped, say for an
        // unknown type, already has its diagnostic; don't report it twice.
        let written: Vec<&str> = input
            .map(|body| {
                body.members
                    .iter()
                    .filter_map(|member| match &member.kind {
                        MemberKind::Field { name, .. } => Some(name.name.as_str()),
                        MemberKind::Elided { name, alias, .. } => {
                            Some(alias.as_ref().unwrap_or(name).name.as_str())
                        }
                        MemberKind::Include(_) | MemberKind::All(_) => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        for label in &uri_labels {
            if !request.labels.contains(label) && !written.contains(&label.as_str()) {
                self.error(
                    file,
                    http.uri.span,
                    format!("URI label {{{label}}} matches no input member; add `{label}` (or `${label}`) to the input"),
                );
            }
        }
        // Decision 35c: these requests carry no body on the wire.
        if matches!(method.as_str(), "GET" | "HEAD" | "DELETE") {
            for member in request
                .body
                .iter()
                .chain(request.payload.iter().map(|p| &p.member))
            {
                self.error(
                    file,
                    http.method.span,
                    format!(
                        "a {method} request has no body: bind `{member}` with `@query` or `@header`"
                    ),
                );
            }
        }

        // Role and keywords together (decisions 26 and 32).
        let idempotency_token = input_members
            .iter()
            .find(|m| m.traits.contains_key(&builtin("idempotencyToken")))
            .map(|m| m.name.clone());
        let readonly = modifiers.contains("readonly") || matches!(role, Some("reads" | "lists"));
        // `updates` implies nothing about repeating: an update need not be
        // idempotent, and one that, say, appends a
        // version is not safe to retry. It says `idempotent` when it is.
        let idempotent = !readonly
            && (modifiers.contains("idempotent")
                || matches!(role, Some("puts" | "deletes"))
                || idempotency_token.is_some());
        if readonly && modifiers.contains("idempotent") {
            self.error(
                file,
                operation.name.span,
                "an operation is `readonly` or `idempotent`, not both",
            );
        }
        match method.as_str() {
            "GET" | "HEAD" if !readonly => self.error(
                file,
                http.method.span,
                format!("a {method} operation must be `readonly`"),
            ),
            "PUT" | "DELETE" if !readonly && !idempotent => self.error(
                file,
                http.method.span,
                format!("a {method} operation must be `idempotent`"),
            ),
            _ => {}
        }
        if readonly {
            traits.insert(builtin("readonly"), Json::Object(JsonMap::new()));
        }
        if idempotent {
            traits.insert(builtin("idempotent"), Json::Object(JsonMap::new()));
        }

        let protocol_headers = self.protocol.request_headers(&request);

        let mut errors = Vec::new();
        for error in own_errors {
            match self.decl(&error.name).map(|d| &d.item.decl) {
                Some(Decl::Error(_)) => errors.push(self.ref_id(&error.name)),
                _ => self.error(
                    file,
                    error.span,
                    format!("`{}` is not an error", error.name),
                ),
            }
        }
        let requirements = self.requirements(file, &id, operation);
        let assigns = self.assigns(file, &id, operation);
        // Its clauses failed to lower, so the IR says `Undeclared` and the
        // shared check, which reads an anonymous operation without
        // requirements as correct, cannot tell it declared some.
        if modifiers.contains("anonymous") && self.unlowered_requirements.contains(&id) {
            self.error(
                file,
                operation.name.span,
                format!(
                    "permissions.anonymous: `{}` is anonymous, so there is no caller to authorize; remove its requirement declarations",
                    operation.name.name
                ),
            );
        }
        self.attach_not_found(&requirements, errors.len(), &mut errors);
        for error in service_errors {
            if !errors.contains(error) {
                errors.push(error.clone());
            }
        }
        for error in &errors {
            self.visit(error);
        }

        let paginated = pagination.and_then(|call| {
            let own = self.pagination_args(file, &call.args);
            let field = |name: &str| {
                own.get(name)
                    .or_else(|| default_pagination.get(name))
                    .and_then(Json::as_str)
                    .map(str::to_owned)
            };
            let paginated = Paginated {
                input_token: field("inputToken")?,
                output_token: field("outputToken")?,
                items: field("items"),
                page_size: field("pageSize"),
            };
            // Member paths and types are checked by crucible_ir::validate.
            traits.insert(builtin("paginated"), Json::Object(own));
            Some(paginated)
        });
        if pagination.is_some() && paginated.is_none() {
            self.error(
                file,
                operation.name.span,
                "pagination needs `inputToken` and `outputToken`, on the operation or as the service default",
            );
        }

        let mut lowered_examples = Vec::new();
        let mut example_traits = Vec::new();
        for example in examples {
            let mut lowered = IrExample {
                title: example.title.value.clone(),
                docs: self.doc(file, example.doc.as_ref()),
                input: None,
                output: None,
                error: None,
                allow_constraint_errors: false,
            };
            let mut raw = JsonMap::new();
            raw.insert("title".into(), Json::String(lowered.title.clone()));
            if let Some(docs) = &lowered.docs {
                raw.insert("documentation".into(), Json::String(docs.clone()));
            }
            let mut parts = BTreeSet::new();
            for part in &example.parts {
                let (kind, span) = match part {
                    ExamplePart::Input(value) => ("input", value.span()),
                    ExamplePart::Output(value) => ("output", value.span()),
                    ExamplePart::Error(name, _) => ("error", name.span),
                };
                if !parts.insert(kind) {
                    self.error(file, span, format!("an example has one `{kind}`"));
                    continue;
                }
                match part {
                    ExamplePart::Input(value) => lowered.input = Some(self.json(file, value)),
                    ExamplePart::Output(value) => lowered.output = Some(self.json(file, value)),
                    ExamplePart::Error(name, value) => {
                        let shape = self.ref_id(&name.name);
                        let content = self.json(file, value);
                        if errors.contains(&shape) {
                            lowered.error = Some(ExampleError { shape, content });
                        } else {
                            // Reported here, at the name, rather than by the
                            // shared validator against the operation.
                            self.error(
                                file,
                                name.span,
                                format!("`{}` is not one of this operation's errors", name.name),
                            );
                        }
                    }
                }
            }
            if let Some(input) = &lowered.input {
                raw.insert("input".into(), input.clone());
            }
            if let Some(output) = &lowered.output {
                raw.insert("output".into(), output.clone());
            }
            if let Some(error) = &lowered.error {
                let mut value = JsonMap::new();
                value.insert("shapeId".into(), Json::String(error.shape.to_string()));
                value.insert("content".into(), error.content.clone());
                raw.insert("error".into(), Json::Object(value));
            }
            example_traits.push(Json::Object(raw));
            lowered_examples.push(lowered);
        }
        if !example_traits.is_empty() {
            traits.insert(builtin("examples"), Json::Array(example_traits));
        }

        let docs = self.doc(file, item.doc.as_ref());
        if let Some(docs) = &docs {
            traits.insert(builtin("documentation"), Json::String(docs.clone()));
        }
        let auth = if modifiers.contains("anonymous") {
            traits.insert(builtin("auth"), Json::Array(Vec::new()));
            Vec::new()
        } else {
            default_auth.to_vec()
        };
        if modifiers.contains("internal") {
            traits.insert(builtin("internal"), Json::Object(JsonMap::new()));
        }
        let has_value = self
            .protocol
            .response_has_value(output_id.as_ref(), &response);
        if stream.is_some() && paginated.is_some() {
            self.error(
                file,
                operation.name.span,
                "a response stream cannot also be paginated",
            );
        }
        Some(IrOperation {
            response_protocol_headers: self.protocol.operation_response_headers(
                &response,
                has_value,
                response_mode,
            ),
            protocol_headers,
            internal: modifiers.contains("internal"),
            id,
            auth,
            anonymous: modifiers.contains("anonymous"),
            resource,
            intent: docs
                .as_deref()
                .and_then(crucible_ir::ir::OperationIntent::from_markdown),
            docs,
            notes: annotations.notes,
            method,
            uri,
            status,
            input: input_id,
            output: output_id,
            response_mode,
            errors,
            readonly,
            idempotent,
            idempotency_token,
            paginated,
            examples: lowered_examples,
            request,
            response,
            traits,
            requirements,
            sender: annotations.sender,
            mcp: annotations.mcp,
            granted_by: Vec::new(),
            assignment_roles: Vec::new(),
            assigns,
        })
    }
}

impl<'a> Lowerer<'a> {
    /// Records an operation's bodies under their generated names, and which
    /// structures travel in HTTP requests and responses.
    pub(super) fn register_bodies(&mut self, decl: DeclRef<'a>) {
        let Decl::Operation(op) = &decl.item.decl else {
            return;
        };
        let labels: Vec<String> = op
            .entries
            .iter()
            .find_map(|entry| match entry {
                OpEntry::Http(http) => Some(
                    http.uri
                        .value
                        .split('?')
                        .next()
                        .unwrap_or_default()
                        .split('/')
                        .filter_map(|part| part.strip_prefix('{').and_then(|p| p.strip_suffix('}')))
                        .map(|label| label.trim_end_matches('+').to_owned())
                        .collect(),
                ),
                _ => None,
            })
            .unwrap_or_default();
        for entry in &op.entries {
            match entry {
                OpEntry::Body(body) => {
                    if body.stream.is_some() {
                        for modifier in &body.modifiers {
                            if body.kind != BodyKind::Input || modifier.name != "strict" {
                                self.error(
                                    decl.file,
                                    modifier.span,
                                    format!(
                                        "`{}` does not apply here; only an input can be `strict`",
                                        modifier.name
                                    ),
                                );
                            }
                        }
                        continue;
                    }
                    let name = match body.kind {
                        BodyKind::Input => self.naming.input(&op.name.name),
                        BodyKind::Output => self.naming.output(&op.name.name),
                    };
                    let body_id = ShapeId::new(self.ns, &name);
                    if let Some(previous) = self.bodies.get(&body_id) {
                        if !std::ptr::eq(previous.body, body) {
                            let (file, span) = (previous.file, previous.body.span);
                            let message = format!(
                                "`{name}` is the generated name of more than one operation body"
                            );
                            self.error(file, span, &message);
                            self.error(decl.file, body.span, message);
                            if !self
                                .rejected_bodies
                                .iter()
                                .any(|(_, source)| std::ptr::eq(source.body, body))
                            {
                                self.rejected_bodies.push((
                                    body_id.clone(),
                                    BodySource {
                                        file: decl.file,
                                        operation: op,
                                        body,
                                        labels: labels.clone(),
                                    },
                                ));
                            }
                        }
                        // Keep the first body and its HTTP role for editor recovery;
                        // repeating the same operation's registration is harmless.
                        continue;
                    }
                    match body.kind {
                        BodyKind::Input => self.http_inputs.insert(body_id.clone()),
                        BodyKind::Output => self.http_outputs.insert(body_id.clone()),
                    };
                    if self.decls.contains_key(name.as_str()) {
                        self.error(
                            decl.file,
                            body.span,
                            format!("`{name}` is the generated name of this body and is already declared"),
                        );
                    }
                    self.bodies.insert(
                        body_id,
                        BodySource {
                            file: decl.file,
                            operation: op,
                            body,
                            labels: labels.clone(),
                        },
                    );
                }
                OpEntry::Errors(errors, _) => {
                    for error in errors {
                        let id = self.ref_id(&error.name);
                        self.http_outputs.insert(id);
                    }
                }
                _ => {}
            }
        }
    }
}
