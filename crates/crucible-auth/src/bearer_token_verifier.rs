use crate::AuthenticateResult;
use axum::http::request::Parts;

/// Verify an access token, including its issuer, expiry and binding to the
/// configured resource. Report provider failures as [`AuthenticateResult::Unavailable`].
#[async_trait::async_trait]
pub trait BearerTokenVerifier: Send + Sync + 'static {
    async fn verify(&self, token: &str, resource: &str, request: &Parts) -> AuthenticateResult;
}
