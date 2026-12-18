use super::values::Checker;
use super::{ContractError, Finding, FindingKind};
use crate::observation::ERROR_HEADER;
use crucible_ir::ir::{
    Bindings, Operation, PayloadKind, ResponseMode, Segment, Service, Shape, Structure,
};
use crucible_ir::{ShapeId, snapshot};
use crucible_server_runtime_rust::FrameworkError;
use http::{HeaderMap, StatusCode};
use regex::Regex;
use serde_json::{Map, Value};
use std::collections::HashMap;

/// A service's compiled model, read as the rules every response must keep.
///
/// The generated server validates what it decodes, not what it encodes: a
/// handler that builds an output by hand, a translation that fills an error,
/// or a middleware that answers by itself can each send what the model does
/// not allow. `check` catches that in a test.
///
/// Responses are checked against the service's current version; a request
/// that names an older API version (`Crucible-Version`) is answered in that
/// version's shapes, which this contract does not model.
#[derive(Debug)]
pub struct Contract {
    service: Service,
    /// Each modelled pattern, compiled once, by its source text.
    patterns: HashMap<String, Regex>,
    framework_errors: bool,
}

impl Contract {
    /// The contract of an already lowered service.
    pub fn new(service: Service) -> Result<Self, ContractError> {
        let mut patterns = HashMap::new();
        for shape in service.shapes.values() {
            match shape {
                Shape::Simple(simple) => compile(&simple.constraints, &mut patterns)?,
                _ => {
                    for member in shape.members() {
                        compile(&member.constraints, &mut patterns)?;
                    }
                }
            }
        }
        Ok(Self {
            service,
            patterns,
            framework_errors: true,
        })
    }

    /// The contract of a compiled model as a model package carries it
    /// (`crucible-model.json`), or of a release snapshot
    /// (`releases/<version>.json`).
    pub fn from_snapshot(text: &str) -> Result<Self, ContractError> {
        Self::new(snapshot::read(text).map_err(ContractError::Model)?)
    }

    /// Compiles the `.cru` package in `dir` and reads its contract.
    #[cfg(feature = "package")]
    pub fn from_package(dir: impl AsRef<std::path::Path>) -> Result<Self, ContractError> {
        Self::new(crucible_lang::load_service(dir.as_ref()).map_err(ContractError::Model)?)
    }

    /// Whether the errors the framework answers outside any model
    /// (`UnauthenticatedException`, `ConflictException`, `MethodNotAllowed`,
    /// `InternalFailure`, ...) conform when an operation does not declare
    /// them. On by default, as the framework sends them for every service.
    pub fn allow_framework_errors(mut self, allow: bool) -> Self {
        self.framework_errors = allow;
        self
    }

    pub fn service(&self) -> &Service {
        &self.service
    }

    /// The operation that serves `method` on `target` (a path, with or
    /// without its query string): the route with the most literal segments
    /// wins, as on the server. `HEAD` is served by a `GET` route.
    pub fn operation(&self, method: &str, target: &str) -> Option<&Operation> {
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let segments: Vec<&str> = path
            .trim_matches('/')
            .split('/')
            .filter(|segment| !segment.is_empty())
            .collect();
        let query: Vec<(&str, &str)> = query
            .split('&')
            .filter(|pair| !pair.is_empty())
            .map(|pair| pair.split_once('=').unwrap_or((pair, "")))
            .collect();
        let mut best: Option<((usize, usize), &Operation)> = None;
        for operation in &self.service.operations {
            let serves = operation.method.eq_ignore_ascii_case(method)
                || (method.eq_ignore_ascii_case("HEAD") && operation.method == "GET");
            if !serves {
                continue;
            }
            let Some(score) = matches(operation, &segments, &query) else {
                continue;
            };
            // Strictly greater: of equal routes the first (by name) wins, so
            // the answer does not depend on iteration details.
            if best.is_none_or(|(top, _)| score > top) {
                best = Some((score, operation));
            }
        }
        best.map(|(_, operation)| operation)
    }

    /// Every way the response breaks the model; empty when it conforms.
    /// `target` is the request's path, with or without its query string.
    pub fn check(
        &self,
        method: &str,
        target: &str,
        status: StatusCode,
        headers: &HeaderMap,
        body: &[u8],
    ) -> Vec<Finding> {
        let operation = self.operation(method, target);
        if status.is_client_error() || status.is_server_error() {
            return self.error(operation, status, headers, body);
        }
        match operation {
            Some(operation) => self.success(
                operation,
                method.eq_ignore_ascii_case("HEAD"),
                status,
                headers,
                body,
            ),
            None => vec![Finding::new(
                "",
                FindingKind::Unrouted,
                format!("a {status} success for {method} {target}, which no operation serves"),
            )],
        }
    }

    /// [`check`](Self::check) for a response known to answer the operation
    /// called `operation`, for a service reached without HTTP routing.
    pub fn check_operation(
        &self,
        operation: &str,
        status: StatusCode,
        headers: &HeaderMap,
        body: &[u8],
    ) -> Vec<Finding> {
        let Some(found) = self
            .service
            .operations
            .iter()
            .find(|candidate| candidate.name() == operation)
        else {
            return vec![Finding::new(
                "",
                FindingKind::UnknownOperation,
                format!("the model has no operation {operation}"),
            )];
        };
        if status.is_client_error() || status.is_server_error() {
            self.error(Some(found), status, headers, body)
        } else {
            self.success(found, false, status, headers, body)
        }
    }

    /// Every way `input`, an operation's whole input as a model value
    /// (members named as in the model, as `Crucible::invoke` and `@examples`
    /// take it), breaks the model. Here an explicit `null` is the clearable
    /// member's "clear", and conforms on a `clearable` member only.
    pub fn check_input(&self, operation: &str, input: &Value) -> Vec<Finding> {
        let Some(found) = self
            .service
            .operations
            .iter()
            .find(|candidate| candidate.name() == operation)
        else {
            return vec![Finding::new(
                "",
                FindingKind::UnknownOperation,
                format!("the model has no operation {operation}"),
            )];
        };
        let mut checker = self.checker();
        let structure = found
            .input
            .as_ref()
            .and_then(|id| self.structure(id).map(|structure| (id, structure)));
        match (structure, input) {
            (Some((id, structure)), Value::Object(object)) => {
                checker.structure("input", id, structure, object, None, &Bindings::default());
            }
            (Some(_), _) => checker.push("input", FindingKind::Type, "not an object"),
            (None, Value::Object(object)) if object.is_empty() => {}
            (None, Value::Null) => {}
            (None, _) => checker.push("input", FindingKind::Body, "the operation takes no input"),
        }
        checker.into_findings()
    }

    fn checker(&self) -> Checker<'_> {
        Checker::new(&self.service, &self.patterns)
    }

    fn success(
        &self,
        operation: &Operation,
        head: bool,
        status: StatusCode,
        headers: &HeaderMap,
        body: &[u8],
    ) -> Vec<Finding> {
        let mut checker = self.checker();
        if status.as_u16() != operation.status {
            checker.push(
                "",
                FindingKind::Status,
                format!(
                    "status {}, the model says {} for {}",
                    status.as_u16(),
                    operation.status,
                    operation.name()
                ),
            );
        }
        let output = operation
            .output
            .as_ref()
            .and_then(|id| self.structure(id).map(|structure| (id, structure)));
        if let Some((_, structure)) = output {
            checker.headers(structure, &operation.response, headers);
        }
        // A HEAD answer has no body, and a stream's items are not one JSON
        // document.
        if head || operation.response_mode == ResponseMode::ServerStream {
            return checker.into_findings();
        }
        match output {
            Some((_, structure)) if operation.response.payload.is_some() => {
                payload(&mut checker, structure, &operation.response, body);
            }
            Some((id, structure)) if !operation.response.body.is_empty() => {
                match serde_json::from_slice::<Map<String, Value>>(body) {
                    Ok(object) => checker.structure(
                        "body",
                        id,
                        structure,
                        &object,
                        Some(&operation.response.body),
                        &operation.response,
                    ),
                    Err(error) => checker.push(
                        "body",
                        FindingKind::Body,
                        format!("not a JSON object: {error}"),
                    ),
                }
            }
            _ => {
                if !(body.is_empty() || body == b"{}") {
                    checker.push("body", FindingKind::Body, "a body where the model has none");
                }
            }
        }
        checker.into_findings()
    }

    fn error(
        &self,
        operation: Option<&Operation>,
        status: StatusCode,
        headers: &HeaderMap,
        body: &[u8],
    ) -> Vec<Finding> {
        let mut checker = self.checker();
        let object = serde_json::from_slice::<Map<String, Value>>(body).ok();
        let header = match headers.get(ERROR_HEADER).map(|value| value.to_str()) {
            Some(Ok(code)) => Some(code.to_owned()),
            Some(Err(_)) => {
                checker.push(
                    format!("header {ERROR_HEADER}"),
                    FindingKind::Header,
                    "not text",
                );
                None
            }
            None => None,
        };
        let typed = object
            .as_ref()
            .and_then(|object| object.get("__type"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let Some(code) = header.clone().or_else(|| typed.clone()) else {
            checker.push(
                "",
                FindingKind::Body,
                format!(
                    "a {} error that names no error (no {ERROR_HEADER} header or `__type`)",
                    status.as_u16()
                ),
            );
            return checker.into_findings();
        };
        let declared: &[ShapeId] = match operation {
            Some(operation) => &operation.errors,
            None => &self.service.errors,
        };
        let modelled = declared.iter().find_map(|id| {
            let structure = self.structure(id)?;
            let info = structure.error.as_ref()?;
            let names = [
                Some(info.wire_code.as_str()),
                info.body_discriminator.as_deref(),
                Some(id.name()),
            ];
            names
                .contains(&Some(code.as_str()))
                .then_some((id, structure, info))
        });
        let Some((id, structure, info)) = modelled else {
            match self.framework_status(&code) {
                Some(expected) => framework(&mut checker, &code, expected, status, object),
                None => checker.push(
                    "",
                    FindingKind::UndeclaredError,
                    match operation {
                        Some(operation) => {
                            format!("`{code}` is not an error {} declares", operation.name())
                        }
                        None => format!(
                            "`{code}` answers a request no operation serves, and the service does not declare it"
                        ),
                    },
                ),
            }
            return checker.into_findings();
        };
        if status.as_u16() != info.status {
            checker.push(
                "",
                FindingKind::Status,
                format!(
                    "`{code}` with status {}, the model says {}",
                    status.as_u16(),
                    info.status
                ),
            );
        }
        if let (Some(header), Some(typed)) = (&header, &typed) {
            let expected = info.body_discriminator.as_deref().unwrap_or(id.name());
            if typed != expected && typed != header {
                checker.push(
                    "body/__type",
                    FindingKind::Body,
                    format!("`{typed}`, but the error is `{expected}`"),
                );
            }
        }
        let bindings = Bindings {
            headers: info.headers.clone(),
            header_encodings: info.header_encodings.clone(),
            timestamp_formats: info.timestamp_formats.clone(),
            payload: info.payload.clone(),
            ..Bindings::default()
        };
        checker.headers(structure, &bindings, headers);
        if info.payload.is_some() {
            payload(&mut checker, structure, &bindings, body);
            return checker.into_findings();
        }
        let Some(mut object) = object else {
            checker.push(
                "body",
                FindingKind::Body,
                "an error body that is not a JSON object",
            );
            return checker.into_findings();
        };
        object.remove("__type");
        let body_members: Vec<String> = structure
            .members
            .iter()
            .filter(|member| !info.headers.iter().any(|b| b.member == member.name))
            .map(|member| member.name.clone())
            .collect();
        checker.structure(
            "body",
            id,
            structure,
            &object,
            Some(&body_members),
            &bindings,
        );
        checker.into_findings()
    }

    fn structure(&self, id: &ShapeId) -> Option<&Structure> {
        match self.service.shape(id) {
            Some(Shape::Structure(structure)) => Some(structure),
            _ => None,
        }
    }

    /// The status the framework answers `code` with, when it is a framework
    /// error and those are allowed.
    fn framework_status(&self, code: &str) -> Option<u16> {
        if !self.framework_errors {
            return None;
        }
        // From the runtime itself, so a renamed or added framework error is
        // picked up rather than copied here. `NotFound` needs a resource to
        // build; its name and status are the modelled NotFoundException's.
        let known = [
            FrameworkError::Unauthenticated,
            FrameworkError::Forbidden,
            FrameworkError::Conflict { message: "" },
            FrameworkError::UnknownOperation,
            FrameworkError::MethodNotAllowed {
                allowed: Vec::new(),
            },
            FrameworkError::UnsupportedMediaType,
            FrameworkError::InternalFailure,
        ];
        known
            .iter()
            .find(|error| error.name() == code)
            .map(FrameworkError::status)
            .or((code == "NotFoundException").then_some(404))
    }
}

/// A framework error's body: `__type` and `message`, and `resourceType` on a
/// not-found.
fn framework(
    checker: &mut Checker<'_>,
    code: &str,
    expected: u16,
    status: StatusCode,
    object: Option<Map<String, Value>>,
) {
    if status.as_u16() != expected {
        checker.push(
            "",
            FindingKind::Status,
            format!(
                "`{code}` with status {}, the framework answers it with {expected}",
                status.as_u16()
            ),
        );
    }
    let Some(object) = object else {
        checker.push(
            "body",
            FindingKind::Body,
            "an error body that is not a JSON object",
        );
        return;
    };
    if !object.get("message").is_some_and(Value::is_string) {
        checker.push(
            "body/message",
            FindingKind::MissingMember,
            "a framework error carries its message",
        );
    }
    for key in object.keys() {
        if !matches!(key.as_str(), "__type" | "message" | "resourceType") {
            checker.push(
                format!("body/{key}"),
                FindingKind::UndeclaredMember,
                "not a member of a framework error",
            );
        }
    }
}

/// The member that is the whole body, raw or as JSON.
fn payload(checker: &mut Checker<'_>, structure: &Structure, bindings: &Bindings, body: &[u8]) {
    let Some(payload) = &bindings.payload else {
        return;
    };
    let Some(member) = structure.member(&payload.member) else {
        return;
    };
    let at = format!("body ({})", member.name);
    if body.is_empty() {
        if member.required_without_default() {
            checker.push(at, FindingKind::MissingMember, "required and absent");
        }
        return;
    }
    match payload.kind {
        PayloadKind::Blob => checker.length(&at, body.len(), &member.constraints),
        PayloadKind::String => match std::str::from_utf8(body) {
            Ok(text) => checker.value(&at, member, &Value::from(text)),
            Err(_) => checker.push(at, FindingKind::Type, "a text payload that is not UTF-8"),
        },
        PayloadKind::Document => match serde_json::from_slice::<Value>(body) {
            Ok(Value::Null) if !member.clearable => {
                checker.push(at, FindingKind::UnexpectedNull, "null")
            }
            Ok(Value::Null) => {}
            Ok(value) => checker.value(&at, member, &value),
            Err(error) => checker.push(at, FindingKind::Body, format!("not JSON: {error}")),
        },
    }
}

/// How specific a route is when it serves the path: (literal segments,
/// literal query parameters), or `None` when it does not.
fn matches(operation: &Operation, path: &[&str], query: &[(&str, &str)]) -> Option<(usize, usize)> {
    let segments = &operation.uri.segments;
    let mut literals = 0;
    let mut at = 0;
    for (index, segment) in segments.iter().enumerate() {
        match segment {
            Segment::Literal(literal) => {
                if path.get(at) != Some(&literal.as_str()) {
                    return None;
                }
                literals += 1;
                at += 1;
            }
            Segment::Label(label) if operation.uri.greedy_labels.contains(label) => {
                // A greedy label takes at least one segment and leaves the
                // rest of the route its own.
                let rest = segments.len() - index - 1;
                let take = path.len().checked_sub(at + rest)?;
                if take == 0 {
                    return None;
                }
                at += take;
            }
            Segment::Label(_) => {
                path.get(at)?;
                at += 1;
            }
        }
    }
    if at != path.len() {
        return None;
    }
    for (key, value) in &operation.uri.query {
        let present = query
            .iter()
            .any(|(k, v)| *k == key.as_str() && value.as_deref().is_none_or(|value| *v == value));
        if !present {
            return None;
        }
    }
    Some((literals, operation.uri.query.len()))
}

fn compile(
    constraints: &crucible_ir::ir::Constraints,
    patterns: &mut HashMap<String, Regex>,
) -> Result<(), ContractError> {
    let Some(pattern) = &constraints.pattern else {
        return Ok(());
    };
    if patterns.contains_key(pattern) {
        return Ok(());
    }
    let failed = |reason: String| ContractError::Pattern {
        pattern: pattern.clone(),
        reason,
    };
    let rust = constraints
        .rust_pattern()
        .map_err(failed)?
        .unwrap_or_else(|| pattern.clone());
    let regex = Regex::new(&rust).map_err(|error| failed(error.to_string()))?;
    patterns.insert(pattern.clone(), regex);
    Ok(())
}
