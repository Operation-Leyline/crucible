// The fixture deprecates Ping; this test still checks its MCP body limits.
#![allow(deprecated)]
use crucible_server_runtime_rust::__generated as generated;
use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
use axum::response::IntoResponse;
use crucible_server_runtime_rust::mcp::{
    EndpointAdmission, McpConfig, ToolAccessPolicy, ToolOverrides, ToolSummary,
};
use crucible_server_runtime_rust::{
    AuthRefusal, Crucible, Hook, OperationAwareMiddleware, OperationJob,
};
use serde_json::{Value, json};
use weather_service::{MemoryCities, weather};

fn service(config: McpConfig) -> Crucible {
    weather_service::builder(Arc::new(MemoryCities::default()))
        .mcp(config)
        .build()
        .unwrap()
}

#[test]
fn runtime_mcp_requires_generated_service_descriptors() {
    use crucible_server_runtime_rust::{BuildError, Operations, ServiceInfo};

    static WITHOUT_MCP: ServiceInfo = {
        let base = &(weather::SERVICE);
        generated::service_info(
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
    let operations = Operations::builder(&WITHOUT_MCP).build().unwrap();
    let result = Crucible::builder(operations)
        .defaults()
        .mcp(McpConfig::new().allow_all_external())
        .build();
    assert!(
        matches!(result, Err(BuildError::Prepare(message)) if message.contains("enable .mcp()"))
    );
    assert!(weather::SERVICE.mcp_tools.is_some());
}

#[tokio::test]
async fn opt_in_custom_path_serves_json_over_real_http() {
    let default = weather_service::service(Arc::new(MemoryCities::default()));
    assert_eq!(
        request(&default, "POST", &rpc("ping", json!({})).to_string(), &[])
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    let service = service(
        McpConfig::new()
            .allow_all_external()
            .path("/agents/mcp")
            .allow_any_origin(),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, service.into_router()).await.unwrap();
    });
    // The client runtime installs the process TLS provider used by raw reqwest.
    drop(crucible_client_runtime_rust::Config::new(&endpoint));
    let http = reqwest::Client::new();
    for message in [
        rpc(
            "initialize",
            json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}),
        ),
        rpc("tools/list", json!({})),
        rpc("tools/call", json!({"name":"Ping","arguments":{}})),
    ] {
        let response = http
            .post(format!("{endpoint}/agents/mcp"))
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("origin", "https://explicit-wildcard.example")
            .header("mcp-protocol-version", "2025-11-25")
            .body(message.to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), 200);
        assert_eq!(response.headers()["content-type"], "application/json");
        assert!(!response.headers().contains_key("mcp-session-id"));
        let response: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
        assert!(response.get("result").is_some(), "{response}");
    }
    assert_eq!(
        http.get(format!("{endpoint}/agents/mcp"))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        405
    );
    assert_eq!(
        http.post(format!("{endpoint}/mcp"))
            .body("{}")
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        400
    );
    server.abort();
}
fn rpc(method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","id":7,"method":method,"params":params})
}
async fn request(
    service: &Crucible,
    method: &str,
    body: &str,
    headers: &[(&str, &str)],
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut request = Request::builder()
        .uri("/mcp")
        .method(method)
        .header("content-type", "application/json");
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let response = service
        .handle(request.body(Body::from(body.to_owned())).unwrap())
        .await;
    let (parts, body) = response.into_parts();
    (
        parts.status,
        parts.headers,
        to_bytes(body, usize::MAX).await.unwrap().to_vec(),
    )
}
async fn send(service: &Crucible, message: Value) -> Value {
    let (status, _, body) = request(service, "POST", &message.to_string(), &[]).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let response: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(response["id"], message["id"]);
    response
}
async fn call(service: &Crucible, tools: &Value, name: &str, arguments: Value) -> Value {
    let response = send(
        service,
        rpc("tools/call", json!({"name":name,"arguments":arguments})),
    )
    .await;
    if response["result"]["isError"] == false {
        let tool = tools["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == name)
            .unwrap();
        let output = &response["result"]["structuredContent"];
        jsonschema::validator_for(&tool["outputSchema"])
            .unwrap()
            .validate(output)
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(
                response["result"]["content"][0]["text"].as_str().unwrap()
            )
            .unwrap(),
            *output
        );
    }
    response
}

#[tokio::test]
async fn discovery_and_every_operation_output_match_schemas() {
    let service = service(
        McpConfig::new()
            .allow_all_external()
            .endpoint_guard(|_: &axum::http::request::Parts| {
                crucible_server_runtime_rust::Context::current().set_attribute(
                    crucible_auth::Principal::new(
                        "user",
                        "issuer",
                        crucible_auth::TokenKind::Access,
                    )
                    .with_scopes(["weather/photos:write"]),
                );
                EndpointAdmission::Admit
            })
            .server_info("Weather", "1"),
    );
    let init = send(&service,rpc("initialize",json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}))).await;
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(
        init["result"]["serverInfo"],
        json!({"name":"Weather","version":"1"})
    );
    assert_eq!(
        init["result"]["capabilities"],
        json!({"tools":{"listChanged":false}})
    );
    let (status, _, body) = request(
        &service,
        "POST",
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert!(body.is_empty());
    assert_eq!(
        send(&service, rpc("ping", json!({}))).await["result"],
        json!({})
    );
    let tools = send(&service, rpc("tools/list", json!({}))).await["result"].clone();
    let photo = tools["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "put_city_photo")
        .unwrap();
    assert_eq!(photo["title"], "Store City Photo");
    assert_eq!(photo["annotations"]["destructiveHint"], false);
    assert_eq!(photo["annotations"]["openWorldHint"], false);
    let descriptor = weather::MCP_TOOLS
        .iter()
        .find(|t| t.name == "put_city_photo")
        .unwrap();
    assert!(descriptor.annotated);
    assert_eq!(descriptor.operation, "PutCityPhoto");
    assert_eq!(descriptor.required_scope, Some("weather/photos:write"));
    let golden =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/mcp_tools.json");
    if std::env::var_os("CRUCIBLE_BLESS").is_some() {
        std::fs::create_dir_all(golden.parent().unwrap()).unwrap();
        std::fs::write(
            &golden,
            format!("{}\n", serde_json::to_string_pretty(&tools).unwrap()),
        )
        .unwrap();
    }
    assert_eq!(
        tools,
        serde_json::from_str::<Value>(&std::fs::read_to_string(golden).unwrap()).unwrap()
    );
    let created = call(
        &service,
        &tools,
        "CreateCity",
        json!({"name":"Paris","expectedRevision":12,"clientToken":"stable"}),
    )
    .await;
    assert_eq!(created["result"]["isError"], false);
    let id = created["result"]["structuredContent"]["city"]["id"]
        .as_str()
        .unwrap();
    for (name, args) in [
        ("GetCity", json!({"cityId":id,"at":"2026-10-01T12:00:00Z"})),
        ("ListCities", json!({"maxResults":1,"nextToken":null})),
        ("GetCityPhoto", json!({"cityId":id})),
        (
            "put_city_photo",
            json!({"cityId":id,"photo":"YWJj","caption":"caption"}),
        ),
        ("GetCityPhoto", json!({"cityId":id})),
        ("Ping", json!({})),
        ("Status", json!({})),
    ] {
        assert_eq!(
            call(&service, &tools, name, args).await["result"]["isError"],
            false,
            "{name}"
        );
    }
    let error = call(&service, &tools, "GetCity", json!({"cityId":"c-00000099"})).await;
    assert_eq!(error["result"]["isError"], true, "{error}");
    let detail: Value =
        serde_json::from_str(error["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(detail["name"], "NotFoundError");
    assert_eq!(detail["message"], "no such city");
    assert!(error["result"].get("structuredContent").is_none());
    for args in [
        json!({}),
        json!({"name":"x".repeat(41)}),
        json!({"name":42}),
        json!({"name":"Paris","extra":true}),
    ] {
        let response = call(&service, &tools, "CreateCity", args.clone()).await;
        assert_eq!(response["error"]["code"], -32602, "{args}: {response}");
    }
    // A schema failure names where and which keyword, never the value.
    let wrong = call(&service, &tools, "CreateCity", json!({"name":["hunter2"]})).await;
    assert_eq!(wrong["error"]["code"], -32602, "{wrong}");
    assert!(!wrong.to_string().contains("hunter2"), "{wrong}");
    assert!(
        wrong
            .to_string()
            .contains("/name does not satisfy the schema's `type`"),
        "{wrong}"
    );
    // The handler can return a value valid for its input override but invalid
    // for the output's narrower target constraints. Never publish that value.
    let invalid_output = call(&service, &tools, "CreateCity", json!({"name":""})).await;
    assert_eq!(invalid_output["error"]["code"], -32603);
    let conflict = call(&service, &tools, "CreateCity", json!({"name":"Paris"})).await;
    assert_eq!(conflict["result"]["isError"], true);
    assert!(
        conflict["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("ConflictError")
    );
}

#[tokio::test]
async fn transport_security_and_json_rpc_errors() {
    let service = service(
        McpConfig::new()
            .allow_all_external()
            .allowed_origins(["https://agent.example"]),
    );
    for method in ["GET", "DELETE", "PUT"] {
        let (status, headers, _) = request(&service, method, "invalid", &[]).await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(headers["allow"], "POST");
    }
    for headers in [
        vec![("origin", "https://evil.example")],
        vec![("origin", "null")],
        vec![
            ("origin", "https://agent.example"),
            ("origin", "https://evil.example"),
        ],
    ] {
        assert_eq!(
            request(&service, "POST", "invalid", &headers).await.0,
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(
        request(
            &service,
            "POST",
            "invalid",
            &[("origin", "https://agent.example")]
        )
        .await
        .0,
        StatusCode::OK
    );
    for version in ["2024-11-05", "garbage"] {
        assert_eq!(
            request(
                &service,
                "POST",
                "invalid",
                &[("mcp-protocol-version", version)]
            )
            .await
            .0,
            StatusCode::BAD_REQUEST
        );
    }
    for (body, code) in [
        ("{", -32700),
        ("[]", -32600),
        (r#"{"jsonrpc":"1.0","id":1,"method":"ping"}"#, -32600),
        (r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#, -32600),
    ] {
        let (_, _, body) = request(&service, "POST", body, &[]).await;
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap()["error"]["code"],
            code
        );
    }
    for (method, params, code) in [
        ("unknown", json!({}), -32601),
        ("tools/call", json!({"name":"unknown"}), -32602),
        ("tools/call", json!({"name":"PutCityPhoto"}), -32602),
        ("tools/call", json!({"name":"Ping","arguments":[]}), -32602),
        ("tools/list", json!({"cursor":"x"}), -32602),
        ("initialize", json!({}), -32602),
        ("ping", json!([]), -32602),
    ] {
        assert_eq!(
            send(&service, rpc(method, params)).await["error"]["code"],
            code
        );
    }
    let init=send(&service,rpc("initialize",json!({"protocolVersion":"unknown","capabilities":{},"clientInfo":{"name":"test","version":"1"}}))).await;
    assert_eq!(init["result"]["protocolVersion"], "2025-11-25");
}

struct OperationAuth;
impl OperationAwareMiddleware for OperationAuth {
    fn before<'a>(
        &'a self,
        job: &'a mut OperationJob<'_>,
    ) -> Hook<'a, crucible_server_runtime_rust::Result<()>> {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::WWW_AUTHENTICATE,
            "Bearer realm=\"weather\"".parse().unwrap(),
        );
        let refusal = if job.context().headers().contains_key("x-forbidden") {
            AuthRefusal::forbidden(headers)
        } else {
            AuthRefusal::unauthorized(headers)
        };
        Hook::Ready(Err(refusal.into()))
    }
}

struct FrameworkOperationAuth;
impl OperationAwareMiddleware for FrameworkOperationAuth {
    fn before<'a>(
        &'a self,
        job: &'a mut OperationJob<'_>,
    ) -> Hook<'a, crucible_server_runtime_rust::Result<()>> {
        let refusal = if job.context().headers().contains_key("x-forbidden") {
            crucible_server_runtime_rust::FrameworkError::Forbidden
        } else {
            crucible_server_runtime_rust::FrameworkError::Unauthenticated
        };
        Hook::Ready(Err(refusal.into()))
    }
}

struct TransportRefusal;
impl crucible_server_runtime_rust::Middleware for TransportRefusal {
    fn before<'a>(
        &'a self,
        _job: &'a mut crucible_server_runtime_rust::Job,
    ) -> Hook<'a, crucible_server_runtime_rust::Result<()>> {
        Hook::Ready(Err(weather::ConflictError {
            message: "transport refused".into(),
        }
        .into()))
    }
}

#[tokio::test]
async fn selected_tool_uses_precomputed_operation_body_limit() {
    let service = weather_service::builder(Arc::new(MemoryCities::default()))
        .mcp(McpConfig::new().allow_all_external())
        .operation_body_limit::<weather::Ping>(1)
        .build()
        .unwrap();
    // Discovery has no selected operation and keeps the service envelope limit.
    assert!(send(&service, rpc("tools/list", json!({}))).await["result"]["tools"].is_array());
    let message = rpc("tools/call", json!({"name":"Ping","arguments":{}}));
    let (status, _, body) = request(&service, "POST", &message.to_string(), &[]).await;
    assert_eq!(status, StatusCode::OK);
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["error"]["code"], -32602);
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("larger than 1 bytes")
    );
}

#[tokio::test]
async fn pre_dispatch_failures_preserve_http_errors() {
    let limited = weather_service::builder(Arc::new(MemoryCities::default()))
        .mcp(McpConfig::new().allow_all_external())
        .body_limit(1)
        .build()
        .unwrap();
    let refused = weather_service::builder(Arc::new(MemoryCities::default()))
        .mcp(McpConfig::new().allow_all_external())
        .middleware(TransportRefusal)
        .build()
        .unwrap();
    for (service, status, error) in [
        (limited, StatusCode::BAD_REQUEST, "ValidationError"),
        (refused, StatusCode::CONFLICT, "ConflictError"),
    ] {
        let (actual, headers, body) =
            request(&service, "POST", &rpc("ping", json!({})).to_string(), &[]).await;
        assert_eq!(actual, status);
        assert!(headers.contains_key("x-request-id"));
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["__type"], error);
        assert!(body.get("jsonrpc").is_none());
    }
}

#[tokio::test]
async fn framework_auth_refusals_keep_http_status_in_mcp() {
    let service = weather_service::builder(Arc::new(MemoryCities::default()))
        .mcp(McpConfig::new().allow_all_external())
        .operation_middleware(FrameworkOperationAuth)
        .build()
        .unwrap();
    for (headers, status) in [
        (vec![], StatusCode::UNAUTHORIZED),
        (vec![("x-forbidden", "1")], StatusCode::FORBIDDEN),
    ] {
        let (actual, _, body) = request(
            &service,
            "POST",
            &rpc("tools/call", json!({"name":"CreateCity","arguments":{}})).to_string(),
            &headers,
        )
        .await;
        assert_eq!(actual, status);
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert!(body.get("jsonrpc").is_none(), "{body}");
    }
}

#[tokio::test]
async fn endpoint_and_operation_auth_remain_http_refusals() {
    let guarded = service(McpConfig::new().allow_all_external().endpoint_guard(
        |parts: &axum::http::request::Parts| {
            if parts
                .headers
                .get("authorization")
                .is_some_and(|v| v == "Bearer good")
            {
                EndpointAdmission::Admit
            } else {
                EndpointAdmission::Respond(
                    (
                        StatusCode::UNAUTHORIZED,
                        [(header::WWW_AUTHENTICATE, "Bearer")],
                    )
                        .into_response(),
                )
            }
        },
    ));
    for method in [
        "initialize",
        "tools/list",
        "ping",
        "tools/call",
        "notifications/initialized",
    ] {
        let (status, headers, body) =
            request(&guarded, "POST", &rpc(method, json!({})).to_string(), &[]).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(headers["www-authenticate"], "Bearer");
        assert!(body.is_empty());
    }
    assert_eq!(
        request(&guarded, "POST", "invalid", &[]).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        request(&guarded, "GET", "", &[]).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        request(
            &guarded,
            "POST",
            &rpc("ping", json!({})).to_string(),
            &[("authorization", "Bearer good")]
        )
        .await
        .0,
        StatusCode::OK
    );
    let (_, headers, _) = request(
        &guarded,
        "POST",
        &rpc("tools/list", json!({})).to_string(),
        &[("authorization", "Bearer good")],
    )
    .await;
    assert_eq!(headers[header::CACHE_CONTROL], "private, no-store");
    let service = weather_service::builder(Arc::new(MemoryCities::default()))
        .mcp(McpConfig::new().allow_all_external())
        .operation_middleware(OperationAuth)
        .build()
        .unwrap();
    for (headers, status) in [
        (vec![], StatusCode::UNAUTHORIZED),
        (vec![("x-forbidden", "1")], StatusCode::FORBIDDEN),
    ] {
        let (actual, headers, body) = request(
            &service,
            "POST",
            &rpc("tools/call", json!({"name":"CreateCity","arguments":{}})).to_string(),
            &headers,
        )
        .await;
        assert_eq!(actual, status);
        assert!(headers.contains_key(header::WWW_AUTHENTICATE));
        assert!(body.is_empty());
    }
}

#[tokio::test]
async fn envelope_limit_stops_reading_before_the_service_buffer_fills() {
    use futures_util::{StreamExt, stream};
    let ping = rpc("ping", json!({})).to_string();
    let app = service(
        McpConfig::new()
            .allow_all_external()
            .max_request_bytes(ping.len()),
    );
    assert_eq!(request(&app, "POST", &ping, &[]).await.0, StatusCode::OK);
    struct ReadEnvelope;
    impl crucible_server_runtime_rust::Middleware for ReadEnvelope {
        fn before<'a>(
            &'a self,
            job: &'a mut crucible_server_runtime_rust::Job,
        ) -> Hook<'a, crucible_server_runtime_rust::Result<()>> {
            Hook::wait(job.read_body())
        }
    }
    let eager = weather_service::builder(Arc::new(MemoryCities::default()))
        .mcp(
            McpConfig::new()
                .allow_all_external()
                .max_request_bytes(ping.len()),
        )
        .middleware(ReadEnvelope)
        .build()
        .unwrap();
    for (app, limit) in [
        (app, ping.len()),
        (eager, ping.len()),
        (service(McpConfig::new().allow_all_external()), 1024 * 1024),
    ] {
        let chunks = stream::iter([Ok::<_, std::io::Error>(vec![b' '; limit + 1])])
            .chain(stream::once(async { panic!("polled past the MCP limit") }));
        let response = app
            .handle(
                Request::post("/mcp")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from_stream(chunks))
                    .unwrap(),
            )
            .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert!(String::from_utf8_lossy(&body).contains(&format!("larger than {limit} bytes")));
    }
}

#[tokio::test]
async fn tool_output_limit_counts_serialized_bytes_and_withholds_both_copies() {
    let app = service(McpConfig::new().allow_all_external().max_output_bytes(2));
    let ping = send(&app, rpc("tools/call", json!({"name":"Ping"}))).await;
    assert_eq!(ping["result"]["content"][0]["text"], "{}");
    let message = rpc(
        "tools/call",
        json!({
            "name":"CreateCity",
            "arguments":{"name":"SecretCity","expectedRevision":12,"clientToken":"stable"}
        }),
    );
    let result = send(&app, message).await;
    assert_eq!(result["result"]["isError"], true);
    assert!(result["result"].get("structuredContent").is_none());
    assert!(!result.to_string().contains("SecretCity"));
    assert!(
        result["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("byte limit")
    );
}

async fn assert_unknown(app: &Crucible, name: &str) {
    let reply = send(app, rpc("tools/call", json!({"name":name}))).await;
    assert_eq!(
        reply["error"],
        json!({"code":-32602,"message":"Unknown tool"})
    );
}

#[tokio::test]
async fn exposure_is_explicit_and_denials_win_in_any_order() {
    let empty = service(McpConfig::new());
    assert_eq!(
        send(&empty, rpc("tools/list", json!({}))).await["result"],
        json!({"tools":[]})
    );
    assert_unknown(&empty, "GetCity").await;
    assert_unknown(&empty, "put_city_photo").await;

    let app = service(
        McpConfig::new()
            .deny_operations(["ListCities"])
            .filter(|d| d.read_only)
            .allow_operations(["ListCities", "Status", "CreateCity"])
            .tool::<weather::GetCity>()
            .allow_annotated(),
    );
    let list = send(&app, rpc("tools/list", json!({}))).await;
    let names: Vec<_> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["GetCity", "Status"]);
    for name in ["ListCities", "CreateCity", "put_city_photo", "Ping"] {
        assert_unknown(&app, name).await;
    }
}

#[test]
fn invalid_tool_selection_fails_at_build() {
    for (config, reason) in [
        (McpConfig::new().allow_operations(["Missing"]), "Missing"),
        (
            McpConfig::new().tool_with::<weather::GetCity>(ToolOverrides {
                name: Some("bad name"),
                ..Default::default()
            }),
            "invalid MCP tool name",
        ),
        (
            McpConfig::new().tool_with::<weather::GetCity>(ToolOverrides {
                required_scope: Some("two scopes"),
                ..Default::default()
            }),
            "invalid MCP OAuth scope",
        ),
        (
            McpConfig::new()
                .allow_all_external()
                .tool_with::<weather::GetCity>(ToolOverrides {
                    name: Some("Status"),
                    ..Default::default()
                }),
            "duplicate MCP tool Status",
        ),
    ] {
        let err = weather_service::builder(Arc::new(MemoryCities::default()))
            .mcp(config)
            .build()
            .err()
            .unwrap();
        assert!(err.to_string().contains(reason), "{err}");
    }
}

struct Visibility;

#[crucible_server_runtime_rust::async_trait]
impl ToolAccessPolicy for Visibility {
    async fn visible_tools(
        &self,
        _: &crucible_server_runtime_rust::Context,
        tools: &[ToolSummary<'_>],
    ) -> Vec<bool> {
        match tools {
            [first, second, third] => {
                assert_eq!(
                    [first.name, second.name, third.name],
                    ["Lookup", "Status", "put_city_photo"]
                );
                assert_eq!(first.operation, Some("GetCity"));
                assert!(first.read_only && first.destructive);
                vec![true, false]
            }
            [tool] if tool.name == "put_city_photo" => vec![],
            [tool] => vec![tool.name == "Lookup"],
            _ => panic!("expected a batch or one call target"),
        }
    }
}

#[tokio::test]
async fn visibility_is_batched_private_and_fails_closed_before_scope_challenges() {
    let app = service(
        McpConfig::new()
            .allow_annotated()
            .tool::<weather::Status>()
            .tool_with::<weather::GetCity>(ToolOverrides {
                name: Some("Lookup"),
                title: Some("Find city"),
                destructive: Some(true),
                open_world: Some(true),
                ..Default::default()
            })
            .tool_access_policy(Visibility),
    );
    let (status, headers, body) =
        request(&app, "POST", &rpc("tools/list", json!({})).to_string(), &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CACHE_CONTROL], "private, no-store");
    let list: Value = serde_json::from_slice(&body).unwrap();
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["title"], "Find city");
    assert_eq!(tools[0]["annotations"]["openWorldHint"], true);
    for name in ["GetCity", "Status", "put_city_photo"] {
        assert_unknown(&app, name).await;
    }
    let result = send(
        &app,
        rpc(
            "tools/call",
            json!({"name":"Lookup","arguments":{"cityId":"c-00000099"}}),
        ),
    )
    .await;
    assert_eq!(result["result"]["isError"], true);
}

#[tokio::test]
async fn annotated_tools_require_their_scope_even_without_an_authenticator() {
    let app = service(McpConfig::new().allow_annotated());
    let list = send(&app, rpc("tools/list", json!({}))).await;
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["name"], "put_city_photo");
    let (status, headers, body) = request(
        &app,
        "POST",
        &rpc("tools/call", json!({"name":"put_city_photo"})).to_string(),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        headers[header::WWW_AUTHENTICATE],
        r#"Bearer error="insufficient_scope", scope="weather/photos:write""#
    );
    assert!(body.is_empty());
}

#[tokio::test]
async fn numbers_outside_f64_or_fractional_return_invalid_arguments_over_mcp() {
    let app = service(McpConfig::new().allow_all_external());
    let almost_one = format!("1.{}1", "0".repeat(400));

    // Modelled Long (`expectedRevision`) and Integer (`maxResults`): out-of-f64 and
    // non-integral numbers that round to integers must return JSON-RPC -32602, not panic.
    for (body, expected_keyword) in [
        (
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"CreateCity","arguments":{"name":"Paris","expectedRevision":1e309}}}"#
                .to_owned(),
            "anyOf",
        ),
        (
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"CreateCity","arguments":{"name":"Paris","expectedRevision":-1e309}}}"#
                .to_owned(),
            "anyOf",
        ),
        (
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"CreateCity","arguments":{"name":"Paris","expectedRevision":1e1000000000}}}"#
                .to_owned(),
            "anyOf",
        ),
        (
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"CreateCity","arguments":{"name":"Paris","expectedRevision":1e-325}}}"#
                .to_owned(),
            "anyOf",
        ),
        (
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"CreateCity","arguments":{"name":"Paris","expectedRevision":1e-999}}}"#
                .to_owned(),
            "anyOf",
        ),
        (
            format!(
                r#"{{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{{"name":"CreateCity","arguments":{{"name":"Paris","expectedRevision":{almost_one}}}}}}}"#
            ),
            "anyOf",
        ),
        (
            r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"ListCities","arguments":{"maxResults":1e309}}}"#
                .to_owned(),
            "anyOf",
        ),
        (
            r#"{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"ListCities","arguments":{"maxResults":1e-325}}}"#
                .to_owned(),
            "anyOf",
        ),
    ] {
        let (status, _, bytes) = request(&app, "POST", &body, &[]).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let reply: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(reply["error"]["code"], -32602, "{body}: {reply}");
        assert!(
            reply["error"]["message"]
                .as_str()
                .unwrap()
                .contains(expected_keyword),
            "{body}: {reply}"
        );
    }

    // Integral spellings (`1.0`, `1e2`, `100e-2`) pass JSON Schema `integer` validation
    // (before Rust `i64` decoding rejects non-integer JSON tokens).
    for (id, city, rev) in [
        (10, "Rome", "1.0"),
        (11, "Oslo", "1e2"),
        (12, "Bern", "100e-2"),
    ] {
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"CreateCity","arguments":{{"name":"{city}","expectedRevision":{rev}}}}}}}"#
        );
        let (status, _, bytes) = request(&app, "POST", &body, &[]).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let reply: Value = serde_json::from_slice(&bytes).unwrap();
        let message = reply["error"]["message"].as_str().unwrap_or_default();
        assert!(
            !message.contains("does not satisfy the schema"),
            "{body}: {reply}"
        );
    }
}
