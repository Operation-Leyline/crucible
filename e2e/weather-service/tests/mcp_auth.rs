#[path = "support/mcp.rs"]
mod support;

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
    response::Response,
};
use crucible_auth::{JwtAuthenticator, McpAuthenticator, test_support::TestTokenIssuer};
use crucible_server_runtime_rust::Crucible;
use serde_json::json;
use support::{RESOURCE, SCOPE, assert_challenge, authorization, bearer, claims, issuer, service};

async fn call(service: &Crucible, credentials: &[&str]) -> Response {
    let mut request = Request::post("/mcp").header(header::CONTENT_TYPE, "application/json");
    for value in credentials {
        request = request.header(header::AUTHORIZATION, *value);
    }
    service
        .handle(
            request
                .body(Body::from(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#))
                .unwrap(),
        )
        .await
}

async fn invalid(service: &Crucible, credentials: &[&str]) {
    let response = call(service, credentials).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_challenge(
        response.headers()[header::WWW_AUTHENTICATE]
            .to_str()
            .unwrap(),
        Some("invalid_token"),
    );
}

#[tokio::test]
async fn requires_a_single_bound_audience_unless_absent_in_compatibility_mode() {
    let strict = service(authorization());
    let compatible = service(authorization().allow_unbound_cognito_tokens());
    let mut token = claims();
    for aud in [json!(RESOURCE), json!([RESOURCE])] {
        token["aud"] = aud;
        assert_eq!(
            call(&strict, &[&bearer(&token)]).await.status(),
            StatusCode::OK
        );
    }
    for aud in [
        json!("https://other.example"),
        json!([RESOURCE, "https://other.example"]),
    ] {
        token["aud"] = aud;
        for app in [&strict, &compatible] {
            invalid(app, &[&bearer(&token)]).await;
        }
    }
    token.as_object_mut().unwrap().remove("aud");
    invalid(&strict, &[&bearer(&token)]).await;
    assert_eq!(
        call(&compatible, &[&bearer(&token)]).await.status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn challenges_distinguish_missing_invalid_and_insufficient_credentials() {
    let app = service(authorization());
    let missing = call(&app, &[]).await;
    assert_eq!(missing.status(), StatusCode::UNAUTHORIZED);
    assert_challenge(
        missing.headers()[header::WWW_AUTHENTICATE]
            .to_str()
            .unwrap(),
        None,
    );
    let mut token = claims();
    token["scope"] = json!("openid");
    let forbidden = call(&app, &[&bearer(&token)]).await;
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);
    assert_challenge(
        forbidden.headers()[header::WWW_AUTHENTICATE]
            .to_str()
            .unwrap(),
        Some("insufficient_scope"),
    );

    invalid(&app, &["Bearer malformed"]).await;
    let valid = bearer(&claims());
    invalid(&app, &[&valid, &valid]).await;
    for (key, value) in [
        ("exp", json!(1)),
        ("client_id", json!("other")),
        ("token_use", json!("id")),
    ] {
        let mut token = claims();
        token[key] = value;
        invalid(&app, &[&bearer(&token)]).await;
    }
}

#[tokio::test]
async fn issuer_outage_still_allows_a_second_issuer() {
    let offline = TestTokenIssuer::es256("https://offline.example", "offline").unwrap();
    let mut config = offline.access_config(vec!["client".into()]);
    // Keep the port reserved and close each connection without sending JWKS.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    config.jwks_url = format!("http://{}/jwks", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        while let Ok((connection, _)) = listener.accept().await {
            drop(connection);
        }
    });
    let app = service(
        McpAuthenticator::new(
            RESOURCE,
            vec![
                JwtAuthenticator::new(config).unwrap(),
                JwtAuthenticator::with_jwks(
                    issuer().access_config(vec!["client".into()]),
                    issuer().jwks(),
                )
                .unwrap(),
            ],
            SCOPE,
        )
        .unwrap(),
    );
    let mut token = claims();
    token["iss"] = json!("https://offline.example");
    let credential = format!("Bearer {}", offline.mint(&token).unwrap());
    assert_eq!(
        call(&app, &[&credential]).await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        call(&app, &[&bearer(&claims())]).await.status(),
        StatusCode::OK
    );
    server.abort();
}
