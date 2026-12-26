use axum::{
    body::{Body, to_bytes},
    http::{HeaderMap, Request, StatusCode, header, request::Parts},
};
use crucible_auth::{
    AuthenticateResult, BearerTokenVerifier, OpaqueMcpAuthenticator, Principal, TokenKind,
};
use crucible_server_runtime_rust::{
    __generated, Context, Crucible, Error, FrameworkError, Operations, ServiceInfo, async_trait,
    mcp::{
        CustomTool, CustomToolHandler, McpConfig, McpCors, ToolAccessPolicy, ToolCallError,
        ToolContext, ToolSummary, is_mcp_request,
    },
    middlewares::{LogPolicy, LogRecord, LogSink, Metrics, Recorder, RequestRecord, ServiceLog},
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use weather_service::{MemoryCities, weather};

struct Describe;
#[async_trait]
impl CustomToolHandler for Describe {
    async fn call(&self, ctx: ToolContext, args: Value) -> Result<Value, ToolCallError> {
        assert!(is_mcp_request(&ctx.context));
        assert!(!ctx.context.request_id().is_empty());
        match args["mode"].as_str() {
            Some("wait") => std::future::pending().await,
            Some("panic") => panic!("private panic"),
            Some("internal") => Err(ToolCallError::Internal(Error::internal("private cause"))),
            Some("invalid") => Err(ToolCallError::InvalidArguments("private argument".into())),
            Some("tool") => Err(ToolCallError::Tool {
                name: "Missing".into(),
                message: "No graph".into(),
            }),
            Some("invalid-refusal") => Err(ToolCallError::Refusal(FrameworkError::Conflict {
                message: "private conflict",
            })),
            Some("401") => Err(ToolCallError::Refusal(FrameworkError::Unauthenticated)),
            Some("403") => Err(ToolCallError::Refusal(FrameworkError::Forbidden)),
            Some("bad") => Ok(json!({"indexes":"private output"})),
            _ => Ok(
                json!({"graph":args["graph"],"indexes":["by_name"],"caller":ctx.context.attribute::<Principal>().map(|p|p.subject)}),
            ),
        }
    }
}

fn tool(name: &str) -> CustomTool {
    CustomTool::new(
        name,
        "Graph metadata and indexes",
        json!({"type":"object","properties":{
        "labels":{"type":"object","additionalProperties":{"type":"integer"}}}}),
        Describe,
    )
    .output_schema(
        json!({"type":"object","required":["indexes"],"properties":{"indexes":{"type":"array"}}}),
    )
    .title("Describe graph")
    .read_only(true)
    .idempotent(true)
    .open_world(false)
}
fn config() -> McpConfig {
    McpConfig::new().custom_tool(tool("describe"))
}
fn service(config: McpConfig) -> Crucible {
    weather_service::builder(Arc::new(MemoryCities::default()))
        .mcp(config)
        .build()
        .unwrap()
}
fn call(args: Value) -> Value {
    json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"describe","arguments":args}})
}
fn list() -> Value {
    json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})
}
async fn request(app: &Crucible, rpc: Value, token: &str) -> (StatusCode, HeaderMap, Value) {
    let mut req = Request::post("/mcp")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::HOST, "api.example")
        .header(header::ORIGIN, "https://agent.example");
    if !token.is_empty() {
        req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let (parts, body) = app
        .handle(req.body(Body::from(rpc.to_string())).unwrap())
        .await
        .into_parts();
    let bytes = to_bytes(body, usize::MAX).await.unwrap();
    (
        parts.status,
        parts.headers,
        if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        },
    )
}
async fn rpc(app: &Crucible, msg: Value) -> Value {
    let (status, _, value) = request(app, msg, "").await;
    assert_eq!(status, StatusCode::OK);
    value
}

#[derive(Default, Clone)]
struct Records(Arc<Mutex<Vec<Value>>>);
impl LogSink for Records {
    fn write(&self, r: &LogRecord<'_>) {
        self.0
            .lock()
            .unwrap()
            .push(serde_json::to_value(r).unwrap());
    }
}
impl Recorder for Records {
    fn record(&self, r: &RequestRecord<'_>) {
        self.0
            .lock()
            .unwrap()
            .push(json!({"operation":r.operation.map(|op|op.name),"tool":r.mcp_tool,"class":r.class,"error":r.error,"status":r.status}));
    }
}

#[tokio::test]
async fn custom_only_with_no_generated_descriptors_or_operations() {
    static EMPTY: ServiceInfo = {
        let base = &weather::SERVICE;
        __generated::service_info(
            base.id,
            base.version,
            None,
            &[],
            base.errors,
            base.classify,
            base.reject,
            base.internal,
            base.unknown,
        )
    };
    let logs = Records::default();
    let metrics = Records::default();
    let app = Crucible::builder(Operations::builder(&EMPTY).build().unwrap())
        .defaults()
        .middleware(ServiceLog::new(LogPolicy::everything()).sink(logs.clone()))
        .middleware(Metrics::new(metrics.clone()))
        .mcp(config().allow_any_origin())
        .build()
        .unwrap();
    let (_, headers, listing) = request(&app, list(), "").await;
    assert_eq!(headers[header::CACHE_CONTROL], "private, no-store");
    let tool = &listing["result"]["tools"][0];
    assert_eq!(tool["title"], "Describe graph");
    assert_eq!(
        tool["annotations"],
        json!({"readOnlyHint":true,"destructiveHint":false,"openWorldHint":false,"idempotentHint":true})
    );
    let response = rpc(&app, call(json!({"graph":"private graph"}))).await;
    let result = &response["result"];
    assert_eq!(
        result["structuredContent"],
        json!({"graph":"private graph","indexes":["by_name"],"caller":null})
    );
    assert_eq!(
        result["content"][0]["text"],
        result["structuredContent"].to_string()
    );
    let attribution = json!({"name":"describe","custom":true});
    assert_eq!(metrics.0.lock().unwrap()[1]["tool"], attribution);
    for mode in ["bad", "internal", "panic"] {
        let response = rpc(&app, call(json!({"mode":mode}))).await;
        assert_eq!(response["error"]["code"], -32603);
    }
    let records = logs.0.lock().unwrap();
    assert_eq!(records[1]["mcpTool"], attribution);
    assert!(!records[1].to_string().contains("private graph"));
    assert_eq!(records[2]["error"], "InternalFailure");
    assert!(!records[2].to_string().contains("private output"));
    assert!(
        records[3]["cause"]
            .as_str()
            .unwrap()
            .contains("private cause")
    );
    assert!(!records[4].to_string().contains("private panic"));
}

#[test]
fn rejects_invalid_configuration() {
    for (cfg, expected) in [
        (config().custom_tool(tool("describe")), "duplicate"),
        (
            McpConfig::new()
                .tool::<weather::GetCity>()
                .custom_tool(tool("GetCity")),
            "duplicate",
        ),
        (
            McpConfig::new().custom_tool(tool("bad name")),
            "invalid MCP tool name",
        ),
        (
            McpConfig::new().custom_tool(tool("x").required_scope("two scopes")),
            "scope",
        ),
        (
            McpConfig::new().custom_tool(CustomTool::new(
                "x",
                "",
                json!({"type":"array"}),
                Describe,
            )),
            "inputSchema",
        ),
        (
            McpConfig::new()
                .custom_tool(tool("x").output_schema(json!({"type":"object","required":4}))),
            "array",
        ),
    ] {
        let err = weather_service::builder(Arc::new(MemoryCities::default()))
            .mcp(cfg)
            .build()
            .err()
            .expect("invalid tool");
        assert!(err.to_string().contains(expected), "{err}");
    }
}

#[tokio::test]
async fn redaction_and_handler_errors() {
    let app = service(config().allow_any_origin().tool::<weather::GetCity>());
    let listing = rpc(&app, list()).await;
    assert_eq!(listing["result"]["tools"].as_array().unwrap().len(), 2);
    for (args, code) in [
        (json!({"labels":{"private key":"private value"}}), -32602),
        (json!({"mode":"invalid"}), -32602),
        (json!({"mode":"bad"}), -32603),
        (json!({"mode":"internal"}), -32603),
        (json!({"mode":"panic"}), -32603),
    ] {
        let response = rpc(&app, call(args.clone())).await;
        assert_eq!(response["error"]["code"], code);
        assert!(!response.to_string().contains("private"));
        if args.get("labels").is_some() {
            assert!(response.to_string().contains("[key]"));
        }
    }
    let response = rpc(&app, call(json!({"mode":"tool"}))).await;
    assert_eq!(response["result"]["isError"], true);
    assert_eq!(
        serde_json::from_str::<Value>(response["result"]["content"][0]["text"].as_str().unwrap())
            .unwrap(),
        json!({"name":"Missing","message":"No graph"})
    );
}

struct Guard;
#[async_trait]
impl BearerTokenVerifier for Guard {
    async fn verify(&self, token: &str, _: &str, _: &Parts) -> AuthenticateResult {
        let p = Principal::new("alice", "https://issuer.example", TokenKind::Access);
        match token {
            "full" => {
                AuthenticateResult::Authenticated(p.with_scopes(["graph/base", "graph/read"]))
            }
            "limited" => AuthenticateResult::Authenticated(p.with_scopes(["graph/base"])),
            _ => AuthenticateResult::Refused,
        }
    }
}
fn secured() -> McpConfig {
    McpConfig::new()
        .custom_tool(tool("describe").required_scope("graph/read"))
        .allowed_hosts(["api.example"])
        .allowed_origins(["https://agent.example"])
        .cors(McpCors::new())
        .authorization(
            OpaqueMcpAuthenticator::new(
                "https://api.example/mcp",
                Guard,
                ["https://issuer.example"],
                ["graph/base"],
            )
            .unwrap(),
        )
}
#[tokio::test]
async fn admission_discovery_and_refusals() {
    let app = service(secured());
    let msg = call(json!({}));
    for (host, origin) in [
        ("other", "https://agent.example"),
        ("api.example", "https://other"),
    ] {
        let req = Request::post("/mcp")
            .header(header::HOST, host)
            .header(header::ORIGIN, origin)
            .body(Body::from(msg.to_string()))
            .unwrap();
        assert_eq!(app.handle(req).await.status(), 403);
    }
    assert_eq!(request(&app, msg.clone(), "").await.0, 401);
    let prm = app
        .handle(
            Request::get("/.well-known/oauth-protected-resource/mcp")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    let metadata: Value =
        serde_json::from_slice(&to_bytes(prm.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(
        metadata["scopes_supported"],
        json!(["graph/base", "graph/read"])
    );
    assert_eq!(
        request(&app, list(), "limited").await.2["result"]["tools"],
        json!([])
    );
    let (status, headers, _) = request(&app, msg.clone(), "limited").await;
    assert_eq!(status, 403);
    let challenge = headers[header::WWW_AUTHENTICATE].to_str().unwrap();
    assert!(
        challenge.contains("insufficient_scope")
            && challenge.contains("scope=\"graph/base graph/read\"")
            && challenge.contains("resource_metadata")
    );
    let (_, headers, result) = request(&app, msg, "full").await;
    assert_eq!(
        headers[header::ACCESS_CONTROL_ALLOW_ORIGIN],
        "https://agent.example"
    );
    assert_eq!(result["result"]["structuredContent"]["caller"], "alice");
    for status in [401u16, 403] {
        let (actual, h, _) = request(&app, call(json!({"mode":status.to_string()})), "full").await;
        assert_eq!(actual, status);
        assert!(
            h[header::WWW_AUTHENTICATE]
                .to_str()
                .unwrap()
                .contains("resource_metadata")
        );
    }
}
struct Hidden;
#[async_trait]
impl ToolAccessPolicy for Hidden {
    async fn visible_tools(&self, _: &Context, tools: &[ToolSummary<'_>]) -> Vec<bool> {
        tools.iter().map(|t| t.operation.is_some()).collect()
    }
}
#[tokio::test]
async fn visibility_precedes_scope_and_validation() {
    let app = service(secured().tool_access_policy(Hidden));
    assert_eq!(
        request(&app, list(), "full").await.2["result"]["tools"],
        json!([])
    );
    let (status, _, r) = request(&app, call(json!({"labels":{"s":"bad"}})), "limited").await;
    assert_eq!(status, 200);
    assert_eq!(r["error"], json!({"code":-32602,"message":"Unknown tool"}));
}

#[tokio::test]
async fn transport_and_output_limits() {
    let msg = call(json!({"graph":"private graph"}));
    let (status, _, error) = request(
        &service(secured().max_request_bytes(12)),
        msg.clone(),
        "full",
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(error.to_string().contains("larger than 12 bytes"));
    for cfg in [
        config().max_output_bytes(8),
        McpConfig::new().custom_tool(tool("describe").max_output_bytes(8)),
    ] {
        let app = service(cfg.allow_any_origin());
        // The invalid output must hit the limit before schema validation.
        for request in [
            msg.clone(),
            call(json!({"mode":"bad"})),
            call(json!({"mode":"tool"})),
        ] {
            let response = rpc(&app, request).await;
            assert_eq!(response["result"]["isError"], true);
            assert!(
                response["result"]["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("byte limit")
            );
            for secret in ["private", "Missing", "No graph"] {
                assert!(!response.to_string().contains(secret));
            }
        }
    }
}

#[tokio::test]
async fn default_hints_and_per_tool_override_without_output_schema() {
    let describe = CustomTool::new("describe", "Describe", json!({"type":"object"}), Describe)
        .max_output_bytes(256);
    let app = service(
        McpConfig::new()
            .allow_any_origin()
            .max_output_bytes(2)
            .custom_tool(describe),
    );
    let listing = rpc(&app, list()).await;
    let tool = &listing["result"]["tools"][0];
    assert_eq!(
        tool["annotations"],
        json!({"readOnlyHint":false,"destructiveHint":true,"idempotentHint":false})
    );
    assert!(tool.get("outputSchema").is_none());
    assert_eq!(rpc(&app, call(json!({}))).await["result"]["isError"], false);
}

#[tokio::test]
async fn failures_only_logs_and_metrics_record_rpc_faults() {
    let logs = Records::default();
    let metrics = Records::default();
    let app = weather_service::builder(Arc::new(MemoryCities::default()))
        .middleware(ServiceLog::errors_only().sink(logs.clone()))
        .middleware(Metrics::new(metrics.clone()))
        .mcp(config().allow_any_origin())
        .build()
        .unwrap();
    for mode in ["internal", "panic", "invalid-refusal"] {
        let response = rpc(&app, call(json!({"mode":mode}))).await;
        assert_eq!(
            response["error"],
            json!({"code":-32603,"message":"Internal error"})
        );
    }
    let logs = logs.0.lock().unwrap();
    let metrics = metrics.0.lock().unwrap();
    assert_eq!(logs.len(), 3);
    assert_eq!(metrics.len(), 3);
    for (log, metric) in logs.iter().zip(metrics.iter()) {
        assert_eq!(log["outcome"], "fault");
        assert_eq!(log["error"], "InternalFailure");
        assert_eq!(log["status"], 200);
        assert_eq!(log["mcpTool"]["name"], "describe");
        assert!(metric["operation"].is_null());
        assert_eq!(metric["class"], "fault");
        assert_eq!(metric["status"], 200);
        assert_eq!(metric["error"], "InternalFailure");
        assert_eq!(metric["tool"], log["mcpTool"]);
    }
    assert!(logs[0]["cause"].as_str().unwrap().contains("private cause"));
    assert_eq!(logs[1]["cause"], "MCP handler panicked");
    assert_eq!(logs[2]["cause"], "Invalid MCP refusal: ConflictException");
}

#[tokio::test(start_paused = true)]
async fn timeout_during_custom_handler_preserves_cors() {
    let app = Crucible::builder(weather::operations(Arc::new(
        weather_service::Weather::new(Arc::new(MemoryCities::default())),
    )))
    .defaults()
    .request_timeout(std::time::Duration::from_secs(1))
    .mcp(secured())
    .build()
    .unwrap();
    let (status, headers, body) = request(&app, call(json!({"mode":"wait"})), "full").await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body["__type"], "InternalFailure");
    assert_eq!(
        headers[header::ACCESS_CONTROL_ALLOW_ORIGIN],
        "https://agent.example"
    );
    assert_eq!(headers[header::VARY], "Origin");
}

#[tokio::test]
async fn unauthenticated_custom_refusal_challenges_without_discovery() {
    let app = service(config().allow_any_origin());
    let (status, headers, _) = request(&app, call(json!({"mode":"401"})), "").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(headers[header::WWW_AUTHENTICATE], "Bearer");
}

#[tokio::test]
async fn modeled_internal_errors_retain_their_cause_only_in_logs() {
    let logs = Records::default();
    let metrics = Records::default();
    let app = weather_service::builder(Arc::new(MemoryCities::default()))
        .middleware(ServiceLog::errors_only().sink(logs.clone()))
        .middleware(Metrics::new(metrics.clone()))
        .operation_middleware(crucible_server_runtime_rust::before_fn(|_| {
            Err(Error::internal("private modeled cause"))
        }))
        .mcp(
            McpConfig::new()
                .allow_any_origin()
                .tool::<weather::GetCity>(),
        )
        .build()
        .unwrap();
    let mut msg = call(json!({"cityId":"c-00000001"}));
    msg["params"]["name"] = json!("GetCity");
    let response = rpc(&app, msg).await;
    assert_eq!(
        response["error"],
        json!({"code":-32603,"message":"Internal error"})
    );
    let logs = logs.0.lock().unwrap();
    assert_eq!(logs[0]["outcome"], "fault");
    assert!(
        logs[0]["cause"]
            .as_str()
            .unwrap()
            .contains("private modeled cause")
    );
    let metrics = metrics.0.lock().unwrap();
    assert_eq!(metrics[0]["operation"], "GetCity");
    assert_eq!(metrics[0]["class"], "fault");
    assert_eq!(metrics[0]["tool"], json!({"name":"GetCity","custom":false}));
}

struct EchoNumbers;
#[async_trait]
impl CustomToolHandler for EchoNumbers {
    async fn call(&self, _ctx: ToolContext, args: Value) -> Result<Value, ToolCallError> {
        if args.get("emitBadOutput").and_then(Value::as_bool) == Some(true) {
            return Ok(serde_json::from_str(r#"{"count": 1e309}"#).unwrap());
        }
        if args.get("emitTinyOutput").and_then(Value::as_bool) == Some(true) {
            return Ok(serde_json::from_str(r#"{"count": 1e-325}"#).unwrap());
        }
        Ok(json!({ "count": 1, "free": args.get("free").cloned().unwrap_or(Value::Null) }))
    }
}

#[tokio::test]
async fn custom_tool_handles_extreme_and_fractional_numbers_without_panicking() {
    let custom = CustomTool::new(
        "numbers",
        "Check numeric keywords",
        json!({
            "type": "object",
            "properties": {
                "int": { "type": "integer", "minimum": 0, "maximum": 1000 },
                "step": { "type": "number", "multipleOf": 0.1 },
                "exact": { "const": 1 },
                "choice": { "enum": [1, 2, 100] },
                "map": { "type": "object", "additionalProperties": { "type": "integer" } },
                "list": { "type": "array", "items": { "type": "integer" }, "uniqueItems": true },
                "free": {},
                "emitBadOutput": { "type": "boolean" },
                "emitTinyOutput": { "type": "boolean" }
            },
            "additionalProperties": false
        }),
        EchoNumbers,
    )
    .output_schema(json!({
        "type": "object",
        "properties": {
            "count": { "type": "integer", "minimum": 0, "maximum": 100 },
            "free": {}
        },
        "additionalProperties": false
    }));
    let app = service(McpConfig::new().allow_any_origin().custom_tool(custom));

    async fn send_raw(app: &Crucible, raw_body: &str) -> Value {
        let req = Request::post("/mcp")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::HOST, "api.example")
            .header(header::ORIGIN, "https://agent.example")
            .body(Body::from(raw_body.to_owned()))
            .unwrap();
        let (parts, body) = app.handle(req).await.into_parts();
        assert_eq!(parts.status, StatusCode::OK, "{raw_body}");
        serde_json::from_slice(&to_bytes(body, usize::MAX).await.unwrap()).unwrap()
    }

    let almost_one = format!("1.{}1", "0".repeat(400));
    for (args, expected) in [
        (
            r#"{"int": 1e309}"#,
            "/int does not satisfy the schema's `maximum`",
        ),
        (
            r#"{"int": -1e309}"#,
            "/int does not satisfy the schema's `minimum`",
        ),
        (
            r#"{"int": 1e1000000000}"#,
            "/int does not satisfy the schema's `maximum`",
        ),
        (
            r#"{"int": 1e-325}"#,
            "/int does not satisfy the schema's `type`",
        ),
        (
            r#"{"int": 1e-999}"#,
            "/int does not satisfy the schema's `type`",
        ),
        (
            &format!(r#"{{"int": {almost_one}}}"#),
            "/int does not satisfy the schema's `type`",
        ),
        (
            r#"{"step": 1e-325}"#,
            "/step does not satisfy the schema's `multipleOf`",
        ),
        (
            r#"{"exact": 1e309}"#,
            "/exact does not satisfy the schema's `const`",
        ),
        (
            r#"{"choice": 1e309}"#,
            "/choice does not satisfy the schema's `enum`",
        ),
        (
            r#"{"map": {"k": 1e-325}}"#,
            "/map/[key] does not satisfy the schema's `type`",
        ),
        (
            r#"{"list": [1e309, 10e308]}"#,
            "/list does not satisfy the schema's `uniqueItems`",
        ),
    ] {
        let raw = format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"numbers","arguments":{args}}}}}"#
        );
        let reply = send_raw(&app, &raw).await;
        assert_eq!(reply["error"]["code"], -32602, "{args}: {reply}");
        assert_eq!(reply["error"]["message"], expected, "{args}: {reply}");
    }

    // Integral spellings, exact multipleOf, and free-form document numbers pass through unchanged.
    for args in [
        r#"{"int": 1.0, "step": 0.3, "exact": 100e-2, "choice": 1e2}"#,
        r#"{"free": 1e309}"#,
        r#"{"free": 1e-325}"#,
        r#"{"free": 1e1000000000}"#,
    ] {
        let raw = format!(
            r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"numbers","arguments":{args}}}}}"#
        );
        let reply = send_raw(&app, &raw).await;
        assert_eq!(reply["result"]["isError"], false, "{args}: {reply}");
    }
    let reply = send_raw(
        &app,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"numbers","arguments":{"free": 1e309}}}"#,
    )
    .await;
    let expected_free: Value = serde_json::from_str("1e309").unwrap();
    assert_eq!(reply["result"]["structuredContent"]["free"], expected_free);

    // Output validation rejects extreme and fractional output numbers with -32603, never panics.
    for flag in ["emitBadOutput", "emitTinyOutput"] {
        let raw = format!(
            r#"{{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{{"name":"numbers","arguments":{{"{flag}": true}}}}}}"#
        );
        let reply = send_raw(&app, &raw).await;
        assert_eq!(reply["error"]["code"], -32603, "{flag}: {reply}");
    }
}
