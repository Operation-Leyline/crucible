use crucible_auth::{AuthenticateResult, Authenticator, Principal, TokenKind};
use crucible_server_runtime_rust::operation::AuthScheme;

use axum::http::request::Parts;

/// Four bearer tokens (`welcome-token` is runner-welcome, whose `on_connect` pushes a notice): `runner-token` is runner-7, `banned-token` is a
/// runner the service refuses in `on_connect`, `stranger-token` is a caller
/// without `runner:connect`.
pub struct TokenAuthenticator;

fn token(request: &Parts) -> Option<&str> {
    request
        .headers
        .get("authorization")?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
}

#[crucible_server_runtime_rust::async_trait]
impl Authenticator for TokenAuthenticator {
    fn supports(&self, scheme: &AuthScheme) -> bool {
        matches!(scheme, AuthScheme::Bearer)
    }

    fn has_credentials(&self, request: &Parts, _: &AuthScheme) -> bool {
        token(request).is_some()
    }

    async fn authenticate(&self, request: &Parts, _: &AuthScheme) -> AuthenticateResult {
        let subject = match token(request) {
            Some("runner-token") => "runner-7",
            Some("welcome-token") => "runner-welcome",
            Some("banned-token") => "runner-banned",
            Some("stranger-token") => "stranger",
            _ => return AuthenticateResult::Refused,
        };
        AuthenticateResult::Authenticated(Principal::new(
            subject,
            "https://issuer.example",
            TokenKind::Access,
        ))
    }
}
