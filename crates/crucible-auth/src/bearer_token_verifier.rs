use crate::AuthenticateResult;
use axum::http::request::Parts;

/// Check the access token's issuer, allowed client, expiry and binding to the
/// configured resource. Return [`AuthenticateResult::Refused`] for invalid
/// credentials and [`AuthenticateResult::Unavailable`] for provider failures.
/// On success, return a [`crate::TokenKind::Access`] principal with its granted scopes.
#[async_trait::async_trait]
pub trait BearerTokenVerifier: Send + Sync + 'static {
    async fn verify(&self, token: &str, resource: &str, request: &Parts) -> AuthenticateResult;
}
