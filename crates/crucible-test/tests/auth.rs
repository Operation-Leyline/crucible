//! The auth fixtures against `crucible_auth` itself: what they mint
//! verifies, what they call negative is refused, and keys are deterministic.

use axum::http::{HeaderMap, Request};
use crucible_auth::{
    ApiKeyRecord, ApiKeyState, AuthError, AuthenticateResult, Authenticator, JwtAuthenticator,
};
use crucible_server_runtime_rust::operation::AuthScheme;
use crucible_test::auth::{
    Algorithm, NegativeCase, StaticTokens, TEST_AUDIENCE, TEST_ISSUER, TestApiKeys, TestIssuer,
    TokenKind, api_key_principal, malformed_bearers, principal,
};
use jsonwebtoken::{DecodingKey, Header, Validation, decode, jwk::Jwk};
use serde_json::Value;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn parts(case: &NegativeCase) -> axum::http::request::Parts {
    let mut request = Request::new(());
    case.apply_to(&mut request);
    request.into_parts().0
}

fn bearer(value: &str) -> axum::http::request::Parts {
    let mut headers = HeaderMap::new();
    headers.insert("authorization", value.parse().unwrap());
    let mut request = Request::new(());
    *request.headers_mut() = headers;
    request.into_parts().0
}

async fn authenticate(
    authenticator: &dyn Authenticator,
    parts: &axum::http::request::Parts,
) -> AuthenticateResult {
    authenticator.authenticate(parts, &AuthScheme::Bearer).await
}

#[tokio::test]
async fn rs256_and_es256_tokens_verify_with_their_claims() {
    for issuer in [
        TestIssuer::rs256(TEST_ISSUER),
        TestIssuer::es256(TEST_ISSUER),
    ] {
        let verifier = issuer.authenticator([TEST_AUDIENCE]).unwrap();
        let claims = issuer
            .claims("alice")
            .tenant("t-1")
            .scopes(["books:read", "books:write"]);
        let principal = verifier.verify(&issuer.mint(&claims)).await.unwrap();
        assert_eq!(principal.subject, "alice");
        assert_eq!(principal.issuer, TEST_ISSUER);
        assert_eq!(principal.client_id.as_deref(), Some(TEST_AUDIENCE));
        assert!(principal.scopes.contains("books:write"));
        assert_eq!(principal.claims["tenant"], "t-1");
        // A token claim never binds the principal to a tenant.
        assert_eq!(principal.tenant, None);
        let parts = bearer(&issuer.bearer(&claims));
        assert!(matches!(
            authenticate(&verifier, &parts).await,
            AuthenticateResult::Authenticated(_)
        ));
    }
}

#[tokio::test]
async fn publishing_both_key_types_does_not_expand_the_algorithm_allowlist() {
    let rsa = TestIssuer::rs256(TEST_ISSUER);
    let ec = TestIssuer::es256(TEST_ISSUER);
    let keys = serde_json::json!({"keys": [rsa.jwk(), ec.jwk()]});
    let claims = rsa.claims("alice");
    let mut config = rsa.issuer_config([TEST_AUDIENCE]);
    let rsa_only = JwtAuthenticator::with_jwks(config.clone(), keys.clone()).unwrap();
    assert!(rsa_only.verify(&rsa.mint(&claims)).await.is_ok());
    let token = ec.mint(&claims);
    assert!(matches!(
        rsa_only.verify(&token).await,
        Err(AuthError::Refused)
    ));

    config.algorithms.push(Algorithm::ES256);
    let both = JwtAuthenticator::with_jwks(config, keys).unwrap();
    assert!(both.verify(&token).await.is_ok());
}

#[tokio::test]
async fn an_unknown_header_extension_is_refused_only_when_critical() {
    let issuer = TestIssuer::es256(TEST_ISSUER);
    let verifier = issuer.authenticator([TEST_AUDIENCE]).unwrap();
    let claims = issuer.claims("alice").to_value();
    let mut header = Header::new(issuer.algorithm());
    header.kid = Some(issuer.kid().into());
    header.extras.insert("example", true);
    let token = issuer.mint_with(header.clone(), &claims);
    assert_eq!(verifier.verify(&token).await.unwrap().subject, "alice");

    header.crit = Some(vec!["example".into()]);
    let token = issuer.mint_with(header, &claims);
    assert!(matches!(
        authenticate(&verifier, &bearer(&format!("Bearer {token}"))).await,
        AuthenticateResult::Refused
    ));
}

#[tokio::test]
async fn every_negative_case_is_refused() {
    for issuer in [
        TestIssuer::rs256(TEST_ISSUER),
        TestIssuer::es256(TEST_ISSUER),
    ] {
        let verifier = issuer.authenticator([TEST_AUDIENCE]).unwrap();
        // "someone-else" was once the tampered token's forged subject, which
        // left that token unchanged and valid.
        for subject in ["alice", "someone-else"] {
            let claims = issuer.claims(subject);
            let cases = issuer.negative_cases(&claims);
            assert!(cases.len() >= 20, "{}", cases.len());
            for case in cases {
                let result = authenticate(&verifier, &parts(&case)).await;
                assert!(
                    matches!(result, AuthenticateResult::Refused),
                    "{:?} {subject} {}: {result:?}",
                    issuer.algorithm(),
                    case.name
                );
            }
        }
    }
}

#[tokio::test]
async fn expiry_follows_the_verifiers_clock() {
    let issuer = TestIssuer::es256(TEST_ISSUER);
    let claims = issuer
        .claims("alice")
        .issued_at(1_000_000)
        .expires_in(Duration::from_secs(60));
    assert_eq!(claims.get("exp").and_then(Value::as_u64), Some(1_000_060));
    let token = issuer.mint(&claims);
    let at = |seconds| UNIX_EPOCH + Duration::from_secs(seconds);
    let before = issuer
        .authenticator_at([TEST_AUDIENCE], at(1_000_030))
        .unwrap();
    assert!(before.verify(&token).await.is_ok());
    // Past expiry and the verifier's 30-second leeway.
    let after = issuer
        .authenticator_at([TEST_AUDIENCE], at(1_000_100))
        .unwrap();
    assert!(after.verify(&token).await.is_err());
}

#[test]
fn keys_are_deterministic_and_rotation_changes_them() {
    let one = TestIssuer::es256(TEST_ISSUER);
    let again = TestIssuer::es256(TEST_ISSUER);
    assert_eq!(one.jwks(), again.jwks());
    let claims = one.claims("alice").issued_at(1).expires_at(2);
    // ES256 signatures are randomized; RS256 and EdDSA ones are not.
    let rsa = TestIssuer::rs256(TEST_ISSUER);
    assert_eq!(
        rsa.mint(&claims),
        TestIssuer::rs256(TEST_ISSUER).mint(&claims)
    );
    let rotated = one.rotated();
    assert_ne!(rotated.kid(), one.kid());
    assert_ne!(rotated.jwk()["x"], one.jwk()["x"]);
    assert_ne!(
        TestIssuer::es256("https://other.test").jwk()["x"],
        one.jwk()["x"]
    );
    assert_eq!(one.clone().with_kid("k9").jwk()["kid"], "k9");
    assert_eq!(one.jwks()["keys"][0]["kid"], one.kid());
}

#[tokio::test]
async fn a_rotated_key_is_refused_until_published() {
    let issuer = TestIssuer::rs256(TEST_ISSUER);
    let next = issuer.rotated();
    let verifier = issuer.authenticator([TEST_AUDIENCE]).unwrap();
    assert!(
        verifier
            .verify(&next.mint(&next.claims("alice")))
            .await
            .is_err()
    );
    let both = serde_json::json!({ "keys": [issuer.jwk(), next.jwk()] });
    let verifier =
        crucible_auth::JwtAuthenticator::with_jwks(issuer.issuer_config([TEST_AUDIENCE]), both)
            .unwrap();
    assert!(
        verifier
            .verify(&next.mint(&next.claims("alice")))
            .await
            .is_ok()
    );
    assert!(
        verifier
            .verify(&issuer.mint(&issuer.claims("alice")))
            .await
            .is_ok()
    );
}

#[test]
fn eddsa_tokens_verify_against_their_jwk_and_crucible_auth_refuses_the_algorithm() {
    let issuer = TestIssuer::eddsa(TEST_ISSUER);
    let claims = issuer.claims("alice");
    let token = issuer.mint(&claims);
    let jwk: Jwk = serde_json::from_value(issuer.jwk()).unwrap();
    let mut validation = Validation::new(Algorithm::EdDSA);
    validation.set_audience(&[TEST_AUDIENCE]);
    validation.set_issuer(&[TEST_ISSUER]);
    let decoded =
        decode::<Value>(&token, &DecodingKey::from_jwk(&jwk).unwrap(), &validation).unwrap();
    assert_eq!(decoded.claims["sub"], "alice");
    assert_eq!(decoded.header.kid.as_deref(), Some(issuer.kid()));
    // crucible_auth verifies RS256 and ES256 only.
    assert!(issuer.authenticator([TEST_AUDIENCE]).is_err());
    assert!(TestIssuer::new(TEST_ISSUER, Algorithm::HS256).is_err());
}

#[tokio::test]
async fn an_ed25519_token_is_refused_by_an_es256_verifier() {
    let es = TestIssuer::es256(TEST_ISSUER);
    let ed = TestIssuer::eddsa(TEST_ISSUER).with_kid(es.kid());
    let verifier = es.authenticator([TEST_AUDIENCE]).unwrap();
    assert!(
        verifier
            .verify(&ed.mint(&ed.claims("alice")))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn static_tokens_authenticate_exactly_their_principals() {
    let admin = principal("admin").with_scopes(["books:write"]);
    let tokens = StaticTokens::new().with("admin-token", admin.clone());
    assert_eq!(tokens.principal("admin-token"), Some(&admin));
    match authenticate(&tokens, &bearer("Bearer admin-token")).await {
        AuthenticateResult::Authenticated(found) => assert_eq!(found, admin),
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        authenticate(&tokens, &bearer("bearer admin-token")).await,
        AuthenticateResult::Authenticated(_)
    ));
    for case in malformed_bearers("admin-token") {
        assert!(
            matches!(
                authenticate(&tokens, &parts(&case)).await,
                AuthenticateResult::Refused
            ),
            "{}",
            case.name
        );
    }
    assert!(matches!(
        authenticate(&tokens, &bearer("Bearer someone-else")).await,
        AuthenticateResult::Refused
    ));
}

#[tokio::test]
async fn test_api_keys_authenticate_and_revoke_at_once() {
    let keys = TestApiKeys::new("key_");
    let credential = keys.issue("k-1", "t-1");
    assert!(credential.starts_with("key_"));
    let authenticator = keys.authenticator().unwrap();
    match authenticate(&authenticator, &bearer(&format!("Bearer {credential}"))).await {
        AuthenticateResult::Authenticated(found) => {
            assert_eq!(found, api_key_principal("k-1", "t-1"));
            assert_eq!(found.token_kind, TokenKind::ApiKey);
        }
        other => panic!("{other:?}"),
    }
    assert!(keys.revoke(&credential));
    assert!(matches!(
        authenticate(&authenticator, &bearer(&format!("Bearer {credential}"))).await,
        AuthenticateResult::Refused
    ));
    let unknown = keys.unknown();
    assert!(matches!(
        authenticate(&authenticator, &bearer(&format!("Bearer {unknown}"))).await,
        AuthenticateResult::Refused
    ));
    let expired = keys.issue_record(
        ApiKeyRecord::new("k-2", "t-1", ApiKeyState::Active)
            .with_expiry(SystemTime::now() - Duration::from_secs(1)),
    );
    assert!(matches!(
        authenticate(&authenticator, &bearer(&format!("Bearer {expired}"))).await,
        AuthenticateResult::Refused
    ));
    let live = keys.issue("k-3", "t-2");
    keys.set_unavailable(true);
    assert!(matches!(
        authenticate(&authenticator, &bearer(&format!("Bearer {live}"))).await,
        AuthenticateResult::Unavailable(_)
    ));
    keys.set_unavailable(false);
    assert!(keys.lookups() >= 4);
    // Credentials are deterministic per handle and distinct per key.
    let again = TestApiKeys::new("key_");
    assert_eq!(again.issue("k-1", "t-1"), credential);
    assert_ne!(live, credential);
}

#[tokio::test]
async fn api_keys_leave_tokens_to_the_jwt_verifier() {
    // How an AuthenticatorChain beside a JwtAuthenticator tells them apart:
    // the key authenticator claims only credentials with its prefix.
    let issuer = TestIssuer::es256(TEST_ISSUER);
    let keys = TestApiKeys::new("key_");
    let credential = keys.issue("k-1", "t-1");
    let api_keys = keys.authenticator().unwrap();
    let jwt = issuer.authenticator([TEST_AUDIENCE]).unwrap();
    let key_request = bearer(&format!("Bearer {credential}"));
    let token_request = bearer(&issuer.bearer(&issuer.claims("alice")));
    assert!(api_keys.has_credentials(&key_request, &AuthScheme::Bearer));
    assert!(!api_keys.has_credentials(&token_request, &AuthScheme::Bearer));
    assert_eq!(keys.lookups(), 0);
    match authenticate(&jwt, &token_request).await {
        AuthenticateResult::Authenticated(found) => assert_eq!(found.subject, "alice"),
        other => panic!("{other:?}"),
    }
}
