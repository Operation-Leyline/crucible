#[path = "support/mcp.rs"]
mod support;

use crucible_server_runtime_rust::{Crucible, RequestMeta, host};
use serde_json::{Value, json};
use support::{RESOURCE, assert_challenge, authorization, bearer, claims, service};

#[derive(Clone, Copy)]
enum Gateway {
    Rest,
    Http,
}

impl Gateway {
    async fn invoke(
        self,
        service: &Crucible,
        path: &str,
        headers: Value,
        body: Option<Value>,
    ) -> Value {
        let method = if body.is_some() { "POST" } else { "GET" };
        let mut event = match self {
            Self::Rest => json!({
                "httpMethod":method, "path":path,
                "requestContext":{"stage":"prod","requestId":"mcp","httpMethod":method}
            }),
            Self::Http => json!({
                "version":"2.0","routeKey":"$default","rawPath":path,"rawQueryString":"",
                "requestContext":{"stage":"$default","requestId":"mcp",
                    "http":{"method":method,"path":path,"protocol":"HTTP/1.1","sourceIp":"192.0.2.1"}}
            }),
        };
        event["headers"] = headers;
        event["isBase64Encoded"] = json!(false);
        if let Some(body) = body {
            event["headers"]["Content-Type"] = json!("application/json");
            event["body"] = json!(body.to_string());
        }
        let answer =
            host::lambda_event_json_with(service, &event.to_string(), RequestMeta::default())
                .await
                .unwrap();
        serde_json::from_str(answer.get()).unwrap()
    }

    fn header(self, response: &Value, name: &str) -> String {
        let value = match self {
            Self::Rest => &response["multiValueHeaders"][name][0],
            Self::Http => &response["headers"][name],
        };
        value
            .as_str()
            .unwrap_or_else(|| panic!("missing {name}: {response}"))
            .to_owned()
    }
}

fn success(response: &Value) -> Value {
    assert_eq!(response["statusCode"], 200, "{response}");
    serde_json::from_str(response["body"].as_str().unwrap()).unwrap()
}

#[tokio::test]
async fn api_gateway_passes_mcp_requests_and_protocol_versions() {
    let app = service(authorization());
    let token = bearer(&claims());
    for gateway in [Gateway::Rest, Gateway::Http] {
        for (method, params) in [
            (
                "initialize",
                json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}),
            ),
            ("tools/list", json!({})),
            ("tools/call", json!({"name":"Ping","arguments":{}})),
        ] {
            let mut headers = json!({"Authorization":token});
            if method != "initialize" {
                headers["McP-Protocol-VeRsIoN"] = json!("2025-11-25");
            }
            let message = json!({"jsonrpc":"2.0","id":7,"method":method,"params":params});
            let response = gateway.invoke(&app, "/mcp", headers, Some(message)).await;
            let body = success(&response);
            assert_eq!(body["id"], 7);
            let result = &body["result"];
            match method {
                "initialize" => assert_eq!(result["protocolVersion"], "2025-11-25"),
                "tools/list" => assert!(
                    result["tools"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|tool| tool["name"] == "Ping")
                ),
                _ => assert_eq!(result["structuredContent"], json!({})),
            }
        }
        let response = gateway
            .invoke(
                &app,
                "/mcp",
                json!({"Authorization":token,"McP-Protocol-VeRsIoN":"unsupported"}),
                Some(json!({"jsonrpc":"2.0","id":7,"method":"ping"})),
            )
            .await;
        assert_eq!(response["statusCode"], 400);
    }
}

#[tokio::test]
async fn api_gateway_preserves_public_metadata_and_bearer_challenges() {
    let app = service(authorization());
    let mut insufficient = claims();
    insufficient["scope"] = json!("openid");
    for gateway in [Gateway::Rest, Gateway::Http] {
        for (path, field, expected) in [
            (
                "/.well-known/oauth-protected-resource/mcp",
                "resource",
                RESOURCE,
            ),
            (
                "/.well-known/oauth-authorization-server",
                "issuer",
                "https://api.example.com",
            ),
        ] {
            let response = gateway.invoke(&app, path, json!({}), None).await;
            assert_eq!(success(&response)[field], expected);
            assert_eq!(
                gateway.header(&response, "content-type"),
                "application/json"
            );
            assert_eq!(
                gateway.header(&response, "cache-control"),
                "public, max-age=3600"
            );
            assert_eq!(
                gateway.header(&response, "access-control-allow-origin"),
                "*"
            );
        }
        for (headers, status, error) in [
            (json!({}), 401, None),
            (
                json!({"Authorization":bearer(&insufficient)}),
                403,
                Some("insufficient_scope"),
            ),
        ] {
            let response = gateway
                .invoke(
                    &app,
                    "/mcp",
                    headers,
                    Some(json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})),
                )
                .await;
            assert_eq!(response["statusCode"], status);
            assert_challenge(&gateway.header(&response, "www-authenticate"), error);
        }
    }
}
