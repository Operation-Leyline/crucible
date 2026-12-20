use http::request::Parts;
use http::{HeaderValue, Method, StatusCode, header};
use serde_json::{Value, json};

use super::{McpCors, McpRequest, ToolDescriptor, ToolRegistry, ToolSummary};
use crate::body::{Body, Response, response_with};
use crate::endpoint::{EndpointAdmission, Principal, bearer_challenge::bearer_challenge};
use crate::protocol::{Answers, OperationPredicate, Protocol, ProtocolMatch, Route};
use crate::{FrameworkError, Hook, Job, Operations, Prepare, Resolution, Result};

const VERSIONS: &[&str] = &["2025-03-26", "2025-06-18", "2025-11-25"];

#[derive(Clone)]
struct Call {
    id: Value,
    tool: String,
    arguments: Value,
}

/// Stateless Streamable HTTP: one JSON response per request, no SSE or sessions.
/// Use `Builder::mcp` to register this before ordinary protocols.
pub(crate) struct McpProtocol {
    descriptors: Option<&'static [ToolDescriptor]>,
    registry: Option<ToolRegistry<ToolDescriptor>>,
    summaries: Vec<ToolSummary<'static>>,
    config: super::McpConfig,
    discovery: Option<super::oauth_discovery::OAuthDiscovery>,
    /// Well-known path and serialized document, built once in `prepare`.
    metadata: Option<(String, String)>,
}

impl McpProtocol {
    pub(crate) fn new(
        config: super::McpConfig,
        descriptors: Option<&'static [ToolDescriptor]>,
    ) -> Self {
        Self {
            descriptors,
            registry: None,
            summaries: Vec::new(),
            config,
            discovery: None,
            metadata: None,
        }
    }
    fn registry(&self) -> &ToolRegistry<ToolDescriptor> {
        self.registry.as_ref().expect("MCP prepared by builder")
    }

    async fn list(&self, context: &crate::Context, id: Value) -> Response {
        let decisions = match &self.config.policy {
            Some(policy) => Some(policy.visible_tools(context, &self.summaries).await),
            None => None,
        };
        let principal = context.attribute::<Principal>();
        let registry = self.registry();
        let tools = registry
            .descriptors()
            .enumerate()
            .filter(|(i, d)| {
                decisions
                    .as_ref()
                    .is_none_or(|mask| mask.get(*i) == Some(&true))
                    && d.required_scope.is_none_or(|scope| {
                        principal.as_ref().is_none_or(|p| p.scopes.contains(scope))
                    })
            })
            .map(|(i, _)| registry.list()["tools"][i].clone())
            .collect();
        let mut result = json!({});
        result["tools"] = Value::Array(tools);
        rpc_result(id, result)
    }

    fn insufficient_scope(&self, scope: &str) -> Response {
        let challenge = match &self.discovery {
            Some(discovery) => discovery.step_up(scope),
            None => bearer_challenge(Some("insufficient_scope"), &[scope]),
        };
        response_with(
            StatusCode::FORBIDDEN,
            [(header::WWW_AUTHENTICATE, challenge)],
            Body::empty(),
        )
    }

    async fn identify_request(
        &self,
        job: &mut Job,
        operations: &Operations,
        applies: &OperationPredicate<'_>,
    ) -> Result<ProtocolMatch> {
        if !self.owns(job.request()) {
            return Ok(ProtocolMatch::Declined);
        }
        job.select_body_limit(job.body_limit.min(self.config.max_request_bytes))?;
        job.read_body().await?;
        let message: Value = match serde_json::from_slice(job.body()) {
            Ok(value) => value,
            Err(_) => {
                job.respond(rpc_error(Value::Null, -32700, "Parse error"));
                return Ok(ProtocolMatch::Claimed(None));
            }
        };
        let id = message.get("id").cloned().unwrap_or(Value::Null);
        let valid_id = message
            .get("id")
            .is_none_or(|id| id.is_string() || id.as_i64().is_some() || id.as_u64().is_some());
        if !message.is_object()
            || message["jsonrpc"] != "2.0"
            || !message["method"].is_string()
            || !valid_id
        {
            job.respond(rpc_error(Value::Null, -32600, "Invalid Request"));
            return Ok(ProtocolMatch::Claimed(None));
        }
        // Valid notifications have no response, including unsupported methods.
        if message.get("id").is_none() {
            job.respond(response_with(StatusCode::ACCEPTED, [], Body::empty()));
            return Ok(ProtocolMatch::Claimed(None));
        }
        let params = message.get("params");
        if params.is_some_and(|p| !p.is_object()) {
            job.respond(rpc_error(id, -32602, "Invalid params"));
            return Ok(ProtocolMatch::Claimed(None));
        }
        let params = params.cloned().unwrap_or_else(|| json!({}));
        let response = match message["method"].as_str().expect("checked") {
            "initialize" => {
                if !params["protocolVersion"].is_string()
                    || !params["capabilities"].is_object()
                    || !params["clientInfo"]["name"].is_string()
                    || !params["clientInfo"]["version"].is_string()
                {
                    rpc_error(id, -32602, "Invalid initialize params")
                } else {
                    let requested = params["protocolVersion"].as_str().expect("checked");
                    let version = if VERSIONS.contains(&requested) {
                        requested
                    } else {
                        VERSIONS[VERSIONS.len() - 1]
                    };
                    rpc_result(
                        id,
                        json!({"protocolVersion":version,"serverInfo":{"name":self.config.server_name,"version":self.config.server_version},"capabilities":{"tools":{"listChanged":false}}}),
                    )
                }
            }
            "ping" => rpc_result(id, json!({})),
            "tools/list" => {
                let mut response = if params.get("cursor").is_some() {
                    rpc_error(id, -32602, "tools/list pagination is not supported")
                } else {
                    self.list(job.context(), id).await
                };
                response.headers_mut().insert(
                    header::CACHE_CONTROL,
                    HeaderValue::from_static("private, no-store"),
                );
                response
            }
            "tools/call" => {
                let arguments = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let descriptor = params["name"].as_str().and_then(|n| self.registry().get(n));
                if let Some(descriptor) = descriptor
                    && arguments.is_object()
                    && let Some(entry) = operations.entry(descriptor.operation)
                    && applies(entry.info)
                {
                    if let Some(policy) = &self.config.policy
                        && policy
                            .visible_tools(job.context(), &[descriptor.into()])
                            .await
                            .first()
                            != Some(&true)
                    {
                        job.respond(rpc_error(id, -32602, "Unknown tool"));
                        return Ok(ProtocolMatch::Claimed(None));
                    }
                    if let Some(scope) = descriptor.required_scope
                        && !job
                            .context()
                            .attribute::<Principal>()
                            .is_some_and(|p| p.scopes.contains(scope))
                    {
                        job.respond(self.insufficient_scope(scope));
                        return Ok(ProtocolMatch::Claimed(None));
                    }
                    job.context().set_attribute(Call {
                        id,
                        tool: descriptor.name.into(),
                        arguments,
                    });
                    return Ok(ProtocolMatch::Claimed(Some(Route {
                        operation: descriptor.operation,
                        labels: Vec::new(),
                        rejection: None,
                    })));
                }
                rpc_error(id, -32602, "Unknown tool")
            }
            _ => rpc_error(id, -32601, "Method not found"),
        };
        job.respond(response);
        Ok(ProtocolMatch::Claimed(None))
    }
}

impl Protocol for McpProtocol {
    fn fallback(&self) -> bool {
        false
    }
    // Tools are described from the current model.
    fn current_version_only(&self, request: &Parts) -> bool {
        self.owns(request)
    }
    fn owns(&self, request: &Parts) -> bool {
        let path = request.uri.path();
        (path == self.config.path
            || self.discovery.as_ref().is_some_and(|d| path == d.path)
            || self.metadata.as_ref().is_some_and(|(p, _)| p == path))
            && request
                .extensions
                .get::<crate::protocol::Invocation>()
                .is_none()
    }
    fn prepare(&mut self, prepare: &Prepare<'_>) -> std::result::Result<(), String> {
        if !self.config.path.starts_with('/') || self.config.path.contains(['?', '#']) {
            return Err("MCP path must be an absolute URL path".into());
        }
        if self.config.server_name.is_empty() {
            self.config.server_name = prepare.service().id.to_owned();
        }
        if self.config.server_version.is_empty() {
            self.config.server_version = prepare.service().version.to_owned();
        }
        if let Some(metadata) = &self.config.authorization_server {
            let path = metadata.well_known_path()?;
            if path == self.config.path {
                return Err("MCP path collides with the authorization server metadata path".into());
            }
            self.metadata = Some((path, metadata.document()));
        }
        let descriptors = self.descriptors.ok_or(
            "MCP descriptors were not generated; enable .mcp() in the service build script",
        )?;
        let registry = ToolRegistry::from_descriptors(self.config.select(descriptors)?)?;
        self.summaries = registry.descriptors().map(ToolSummary::from).collect();
        if self.config.guard.is_some() && self.config.authorization.is_some() {
            return Err("MCP endpoint_guard and authorization cannot be combined".into());
        }
        self.discovery = self
            .config
            .authorization
            .as_ref()
            .map(|authorization| {
                super::oauth_discovery::OAuthDiscovery::new(
                    authorization.as_ref(),
                    self.config
                        .authorization_server
                        .as_ref()
                        .map(|m| m.issuer()),
                    &self.config.path,
                    registry.descriptors().filter_map(|d| d.required_scope),
                )
            })
            .transpose()?;
        for descriptor in registry.descriptors() {
            if !prepare
                .operations()
                .any(|op| op.name == descriptor.operation && !op.internal)
            {
                return Err(format!(
                    "MCP tool {} targets an unavailable or internal operation",
                    descriptor.name
                ));
            }
        }
        self.registry = Some(registry);
        Ok(())
    }
    fn admit<'a>(&'a self, job: &'a mut Job) -> Hook<'a, Result<()>> {
        Hook::wait(async move {
            if let Some(discovery) = &self.discovery
                && job.request().uri.path() == discovery.path
            {
                job.respond(discovery.response(&job.request().method));
                return Ok(());
            }
            // Authorization server metadata is public for the same reason.
            if let Some((path, document)) = &self.metadata
                && job.request().uri.path() == path
            {
                job.respond(metadata_response(&job.request().method, document));
                return Ok(());
            }
            let request = job.request();
            if let Some(hosts) = &self.config.hosts {
                let mut values = request.headers.get_all(header::HOST).iter();
                if !values
                    .next()
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|host| {
                        hosts
                            .iter()
                            .any(|allowed| allowed.eq_ignore_ascii_case(host))
                    })
                    || values.next().is_some()
                {
                    job.respond(response_with(StatusCode::FORBIDDEN, [], Body::empty()));
                    return Ok(());
                }
            }
            // No Host-derived resource URLs or wildcard origin permission.
            let origins = job.request().headers.get_all(header::ORIGIN);
            if !self.config.any_origin
                && origins.iter().any(|origin| {
                    !origin
                        .to_str()
                        .ok()
                        .is_some_and(|o| self.config.origins.iter().any(|allowed| allowed == o))
                })
            {
                job.respond(response_with(StatusCode::FORBIDDEN, [], Body::empty()));
                return Ok(());
            }
            let mut origin = None;
            if let Some(cors) = &self.config.cors {
                let mut values = origins.iter();
                origin = values.next().cloned();
                if values.next().is_some()
                    || (request.method == Method::OPTIONS && origin.is_none())
                {
                    job.respond(response_with(StatusCode::FORBIDDEN, [], Body::empty()));
                    return Ok(());
                }
                if request.method == Method::OPTIONS {
                    let response = cors.preflight(request);
                    job.context().set_attribute(McpRequest(origin));
                    job.respond(response);
                    return Ok(());
                }
            }
            job.context().set_attribute(McpRequest(origin));
            if let Some(guard) = &self.config.guard
                && let EndpointAdmission::Respond(response) =
                    guard.admit(job.request()).resolve().await
            {
                job.respond(response);
                return Ok(());
            }
            if let Some(authorization) = &self.config.authorization
                && let EndpointAdmission::Respond(response) =
                    authorization.admit(job.request()).resolve().await
            {
                job.respond(response);
                return Ok(());
            }
            if job.request().method != "POST" {
                job.respond(response_with(
                    StatusCode::METHOD_NOT_ALLOWED,
                    [(header::ALLOW, HeaderValue::from_static("POST"))],
                    Body::empty(),
                ));
                return Ok(());
            }
            let versions = job.request().headers.get_all("mcp-protocol-version");
            let version = job
                .request()
                .headers
                .get("mcp-protocol-version")
                .map_or(Some("2025-03-26"), |v| v.to_str().ok());
            if versions.iter().count() > 1 || !version.is_some_and(|v| VERSIONS.contains(&v)) {
                job.respond(response_with(StatusCode::BAD_REQUEST, [], Body::empty()));
                return Ok(());
            }
            // Transport middleware can call read_body before identification.
            job.select_body_limit(job.body_limit.min(self.config.max_request_bytes))?;
            let content_type = job
                .request()
                .headers
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok());
            if !content_type.is_some_and(|v| {
                v.split(';')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .eq_ignore_ascii_case("application/json")
            }) {
                job.respond(response_with(
                    StatusCode::UNSUPPORTED_MEDIA_TYPE,
                    [],
                    Body::empty(),
                ));
            }
            Ok(())
        })
    }
    fn identify_scoped<'a>(
        &'a self,
        job: &'a mut Job,
        operations: &'a Operations,
        applies: &'a OperationPredicate<'a>,
    ) -> Hook<'a, Result<ProtocolMatch>> {
        Hook::wait(self.identify_request(job, operations, applies))
    }
    fn decode<'a>(&'a self, job: &'a mut Job) -> Hook<'a, Result<()>> {
        Hook::Ready((|| {
            let call = job
                .context()
                .attribute::<Call>()
                .ok_or_else(|| crate::Error::internal("missing MCP call"))?;
            let arguments = self
                .registry()
                .arguments(&call.tool, call.arguments)
                .map_err(|message| crate::validate::Rejection::malformed("", message))?;
            let input = job.decode(arguments)?;
            job.set_input(input);
            Ok(())
        })())
    }
    fn write(&self, job: &Job, answers: &Answers<'_>) -> Response {
        if !self.owns(job.request()) {
            return response_with(StatusCode::NOT_FOUND, [], Body::empty());
        }
        // Authenticator chains can substitute modeled errors while retaining
        // the typed refusal on Context. Authentication stays an HTTP refusal,
        // with the ordinary error body and challenge, rather than a tool error.
        let refusal = match job.resolution() {
            Some(Resolution::Framework(error)) => Some(error),
            Some(Resolution::Modelled(_) | Resolution::Internal(_)) => {
                job.context().attribute::<FrameworkError>()
            }
            _ => None,
        };
        if matches!(
            refusal,
            Some(FrameworkError::Unauthenticated | FrameworkError::Forbidden)
        ) {
            return crate::protocol::JsonProtocol.write(job, answers);
        }
        let Some(call) = job.context().attribute::<Call>() else {
            // Failures before tool routing retain their HTTP status and type.
            return crate::protocol::JsonProtocol.write(job, answers);
        };
        match job.resolution() {
            Some(Resolution::Success(output)) => {
                let limit = self.config.max_output_bytes;
                let mut sink = LimitedOutput {
                    bytes: Vec::new(),
                    limit,
                };
                // Bound the wire representation before parsing it. Operations
                // without output use the MCP empty object even on this pass.
                let serialized = if job
                    .context()
                    .operation_metadata()
                    .is_some_and(|m| !m.has_output)
                {
                    Ok(json!({}))
                } else {
                    output
                        .write_json_to(&mut sink)
                        .and_then(|_| serde_json::from_slice(&sink.bytes))
                };
                if let Err(error) = &serialized
                    && error.io_error_kind() == Some(std::io::ErrorKind::FileTooLarge)
                {
                    return output_too_large(call.id, limit);
                }
                let checked = serialized
                    .map_err(|e| e.to_string())
                    .and_then(|value| self.registry().output(&call.tool, value));
                match checked {
                    Ok(output) => {
                        // Projection and JSON normalization can change the length.
                        sink.bytes.clear();
                        if serde_json::to_writer(&mut sink, &output).is_err() {
                            return output_too_large(call.id, limit);
                        }
                        let text = String::from_utf8(sink.bytes).expect("serialized JSON is UTF-8");
                        rpc_result(
                            call.id,
                            json!({"structuredContent":output,"content":[{"type":"text","text":text}],"isError":false}),
                        )
                    }
                    Err(error) => {
                        let mut response =
                            rpc_error(call.id, -32603, "Output does not conform to outputSchema");
                        response
                            .extensions_mut()
                            .insert(crate::protocol::SerializationFailure(error));
                        response
                    }
                }
            }
            Some(Resolution::Modelled(error)) => {
                let descriptor = self.registry().get(&call.tool).expect("selected tool");
                let Some(external) = descriptor
                    .errors
                    .iter()
                    .find(|e| e.name == error.info().name)
                else {
                    return rpc_error(call.id, -32603, "Internal error");
                };
                let fields = error.to_json();
                let message = external
                    .message_member
                    .and_then(|m| fields.get(m))
                    .and_then(Value::as_str)
                    .unwrap_or("operation failed");
                rpc_result(
                    call.id,
                    json!({"content":[{"type":"text","text":json!({"name":external.name,"message":message}).to_string()}],"isError":true}),
                )
            }
            Some(Resolution::Rejected(rejection)) => {
                rpc_error(call.id, -32602, &rejection.summary())
            }
            // A conflict is the caller's to resolve (a reused idempotency
            // token), so the agent sees it as a tool error it can act on; so
            // are a missing resource and a permission the caller lacks, the
            // operation's answers rather than authentication's.
            Some(Resolution::Framework(
                error @ (FrameworkError::Conflict { .. }
                | FrameworkError::NotFound { .. }
                | FrameworkError::PermissionDenied { .. }),
            )) => {
                let mut response = rpc_result(
                    call.id,
                    json!({"content":[{"type":"text","text":json!({"name":error.name(),"message":error.message()}).to_string()}],"isError":true}),
                );
                if matches!(error, FrameworkError::NotFound { .. }) {
                    response
                        .headers_mut()
                        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
                }
                response
            }
            _ => rpc_error(call.id, -32603, "Internal error"),
        }
    }
    fn decorate_response(&self, response: &mut Response) {
        if let Some(discovery) = &self.discovery {
            discovery.decorate(response);
        }
        if self.config.cors.is_some()
            && let Some(McpRequest(Some(origin))) =
                crate::Context::current().attribute::<McpRequest>()
        {
            McpCors::decorate(response, origin);
        }
    }
}

fn output_too_large(id: Value, limit: usize) -> Response {
    let message = "Tool output exceeds the byte limit. Request fewer results or narrow the query.";
    let mut response = rpc_result(
        id,
        json!({"content":[{"type":"text","text":message}],"isError":true}),
    );
    response
        .extensions_mut()
        .insert(crate::protocol::SerializationFailure(format!(
            "MCP tool output exceeds {limit} bytes"
        )));
    response
}

struct LimitedOutput {
    bytes: Vec<u8>,
    limit: usize,
}

impl std::io::Write for LimitedOutput {
    fn write(&mut self, chunk: &[u8]) -> std::io::Result<usize> {
        if chunk.len() > self.limit - self.bytes.len() {
            return Err(std::io::ErrorKind::FileTooLarge.into());
        }
        self.bytes.write(chunk)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(super) fn metadata_response(method: &Method, document: &str) -> Response {
    if !matches!(method.as_str(), "GET" | "HEAD") {
        return response_with(
            StatusCode::METHOD_NOT_ALLOWED,
            [(header::ALLOW, HeaderValue::from_static("GET, HEAD"))],
            Body::empty(),
        );
    }
    response_with(
        StatusCode::OK,
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            ),
            (
                header::CACHE_CONTROL,
                HeaderValue::from_static("public, max-age=3600"),
            ),
            // A public document with no credentials; browser clients may read it.
            (
                header::ACCESS_CONTROL_ALLOW_ORIGIN,
                HeaderValue::from_static("*"),
            ),
        ],
        Body::from(document.to_owned()),
    )
}
fn rpc_result(id: Value, result: Value) -> Response {
    json_response(json!({"jsonrpc":"2.0","id":id,"result":result}))
}
fn rpc_error(id: Value, code: i32, message: &str) -> Response {
    json_response(json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}}))
}
fn json_response(value: Value) -> Response {
    response_with(
        StatusCode::OK,
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        )],
        Body::from(value.to_string()),
    )
}
