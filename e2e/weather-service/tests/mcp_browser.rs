use std::sync::Arc;

use axum::{
    body::{Body, to_bytes},
    http::{HeaderMap, HeaderName, Request, StatusCode, header, request::Parts},
};
use crucible_auth::{
    AuthenticateResult, BearerTokenVerifier, OpaqueMcpAuthenticator, Principal, TokenKind,
};
use crucible_server_runtime_rust::{
    Crucible, Hook, Job, Middleware,
    mcp::{McpConfig, McpCors, is_mcp_request},
};
use serde_json::json;
use weather_service::MemoryCities;

const ORIGIN: &str = "https://agent.example";
const RESOURCE: &str = "https://api.example/mcp";
const PING: &str = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;

struct Verifier;

#[crucible_server_runtime_rust::async_trait]
impl BearerTokenVerifier for Verifier {
    async fn verify(&self, token: &str, resource: &str, request: &Parts) -> AuthenticateResult {
        assert_eq!(resource, RESOURCE);
        assert_eq!(request.uri.path(), "/mcp");
        let principal = Principal::new("person", "https://issuer.example", TokenKind::Access);
        match token {
            "good" => AuthenticateResult::Authenticated(
                principal.with_scopes(["weather/mcp", "weather/read"]),
            ),
            "limited" => AuthenticateResult::Authenticated(principal.with_scopes(["weather/mcp"])),
            "offline" => AuthenticateResult::Unavailable(std::io::Error::other("offline").into()),
            "bad" => AuthenticateResult::Refused,
            _ => panic!("malformed credentials reached the verifier"),
        }
    }
}

struct Observe;

impl Middleware for Observe {
    fn before<'a>(
        &'a self,
        job: &'a mut Job,
    ) -> Hook<'a, crucible_server_runtime_rust::Result<()>> {
        let caller = if is_mcp_request(job.context()) {
            job.context().attribute::<Principal>().unwrap().subject
        } else {
            "api".into()
        };
        job.response_headers_mut()
            .insert("x-caller", caller.parse().unwrap());
        Hook::Ready(Ok(()))
    }
}

fn app() -> Crucible {
    let auth = OpaqueMcpAuthenticator::new(
        RESOURCE,
        Verifier,
        ["https://issuer.example"],
        ["weather/read", "weather/mcp"],
    )
    .unwrap();
    weather_service::builder(Arc::new(MemoryCities::default()))
        .middleware(Observe)
        .mcp(
            McpConfig::new()
                .allowed_hosts(["api.example:443"])
                .allowed_origins([ORIGIN])
                .cors(McpCors::new().allow_header(HeaderName::from_static("x-extra")))
                .authorization(auth),
        )
        .build()
        .unwrap()
}

fn assert_cors(headers: &HeaderMap) {
    assert_eq!(headers[header::ACCESS_CONTROL_ALLOW_ORIGIN], ORIGIN);
    assert_eq!(headers[header::VARY], "Origin");
    assert_eq!(
        headers[header::ACCESS_CONTROL_EXPOSE_HEADERS],
        "WWW-Authenticate, X-Request-Id"
    );
}

#[tokio::test]
async fn preflight_checks_origin_host_method_and_all_headers_before_authentication() {
    let app = app();
    let options = || Request::options("/mcp").header(header::HOST, "API.example:443");
    let valid = || {
        options()
            .header(header::ORIGIN, ORIGIN)
            .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
    };
    let response = app
        .handle(
            valid()
                .header(
                    header::ACCESS_CONTROL_REQUEST_HEADERS,
                    "content-type, AUTHORIZATION, MCP-Protocol-Version, X-Extra",
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let headers = response.headers();
    assert_cors(headers);
    assert_eq!(
        headers[header::ACCESS_CONTROL_ALLOW_METHODS],
        "POST, OPTIONS"
    );
    assert_eq!(
        headers[header::ACCESS_CONTROL_ALLOW_HEADERS],
        "Content-Type, Authorization, MCP-Protocol-Version, x-extra"
    );
    assert_eq!(headers[header::ACCESS_CONTROL_MAX_AGE], "600");
    for req in [
        options().header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST"),
        options()
            .header(header::ORIGIN, "https://other.example")
            .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST"),
        options()
            .header(header::ORIGIN, ORIGIN)
            .header(header::ACCESS_CONTROL_REQUEST_METHOD, "GET"),
        valid()
            .header(header::ACCESS_CONTROL_REQUEST_HEADERS, "Authorization")
            .header(header::ACCESS_CONTROL_REQUEST_HEADERS, "X-Unknown"),
        valid().header(header::HOST, "api.example:443"),
        valid().header(header::ORIGIN, ORIGIN),
        valid().header(header::ACCESS_CONTROL_REQUEST_METHOD, "GET"),
    ] {
        let response = app.handle(req.body(Body::empty()).unwrap()).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert!(
            !response
                .headers()
                .contains_key(header::ACCESS_CONTROL_ALLOW_METHODS)
        );
    }
    for host in [None, Some("api.example"), Some("bad.example:443")] {
        let mut request = Request::post("/mcp").header(header::ORIGIN, ORIGIN);
        if let Some(host) = host {
            request = request.header(header::HOST, host);
        }
        let response = app
            .handle(request.body(Body::from("invalid")).unwrap())
            .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert!(
            !response
                .headers()
                .contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN)
        );
    }
    let disabled = weather_service::builder(Arc::new(MemoryCities::default()))
        .mcp(McpConfig::new().allowed_origins([ORIGIN]))
        .build()
        .unwrap();
    assert_eq!(
        disabled
            .handle(valid().body(Body::empty()).unwrap())
            .await
            .status(),
        StatusCode::METHOD_NOT_ALLOWED
    );
}

#[tokio::test]
async fn opaque_access_tokens_and_challenges_are_visible_to_the_browser() {
    let app = app();
    let oversized = format!("Bearer {}", "x".repeat(65537));
    for (credentials, status, error) in [
        (vec![], 401, None),
        (vec!["Bearer bad"], 401, Some("invalid_token")),
        (
            vec!["Bearer good", "Bearer good"],
            401,
            Some("invalid_token"),
        ),
        (vec![oversized.as_str()], 401, Some("invalid_token")),
        (vec!["Bearer limited"], 403, Some("insufficient_scope")),
        (vec!["Bearer offline"], 503, None),
        (vec!["bEaReR good"], 200, None),
    ] {
        let mut req = Request::post("/mcp")
            .header(header::HOST, "API.example:443")
            .header(header::ORIGIN, ORIGIN)
            .header(header::CONTENT_TYPE, "application/json");
        for value in credentials {
            req = req.header(header::AUTHORIZATION, value);
        }
        let response = app.handle(req.body(Body::from(PING)).unwrap()).await;
        assert_eq!(response.status(), status);
        assert_cors(response.headers());
        if matches!(status, 401 | 403) {
            let challenge = response.headers()[header::WWW_AUTHENTICATE]
                .to_str()
                .unwrap();
            assert!(challenge.contains(r#"resource_metadata="https://api.example/.well-known/oauth-protected-resource/mcp""#));
            assert!(challenge.contains(r#"scope="weather/mcp weather/read""#));
            if let Some(error) = error {
                assert!(challenge.contains(&format!("error=\"{error}\"")));
            } else {
                assert!(!challenge.contains("error="));
            }
        } else {
            assert!(!response.headers().contains_key(header::WWW_AUTHENTICATE));
        }
        if status == 200 {
            assert_eq!(response.headers()["x-caller"], "person");
        }
    }
    let api = app
        .handle(Request::get("/ping").body(Body::empty()).unwrap())
        .await;
    assert_eq!(api.headers()["x-caller"], "api");
    let discovery = app
        .handle(
            Request::get("/.well-known/oauth-protected-resource/mcp")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(discovery.status(), StatusCode::OK);
    let bytes = to_bytes(discovery.into_body(), 4096).await.unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
        json!({
            "resource": RESOURCE, "authorization_servers": ["https://issuer.example"],
            "scopes_supported": ["weather/mcp","weather/read"], "bearer_methods_supported":["header"]
        })
    );
}
