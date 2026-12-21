use crate::{AccessTokenRecord, Clock, GrantRecord, OAuthStore, SystemClock, crypto};
use async_trait::async_trait;
use crucible_auth::{AuthenticateResult, BearerTokenVerifier, Principal, TokenKind};
use crucible_server_runtime_rust::Error;
use http::request::Parts;
use std::sync::Arc;

#[allow(clippy::large_enum_variant)] // Match AuthenticateResult without boxing the success path.
pub enum GrantCheck {
    Allow(Principal),
    Deny,
    Unavailable(Error),
}

/// Recheck application policy (for example, a disabled service account) on
/// every request. Return an access principal with the currently allowed scopes.
#[async_trait]
pub trait GrantAuthorizer: Send + Sync + 'static {
    async fn check_grant(
        &self,
        grant: &GrantRecord,
        access: &AccessTokenRecord,
        request: &Parts,
    ) -> GrantCheck;
}

pub struct OAuthTokenVerifier<S, A> {
    store: Arc<S>,
    authorizer: A,
    clock: Arc<dyn Clock>,
}
impl<S, A> OAuthTokenVerifier<S, A> {
    pub fn new(store: Arc<S>, authorizer: A) -> Self {
        Self {
            store,
            authorizer,
            clock: Arc::new(SystemClock),
        }
    }
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }
}

#[async_trait]
impl<S: OAuthStore, A: GrantAuthorizer> BearerTokenVerifier for OAuthTokenVerifier<S, A> {
    async fn verify(&self, token: &str, resource: &str, request: &Parts) -> AuthenticateResult {
        if token.len() > 256 || !crypto::valid_token(token, crypto::ACCESS) {
            return AuthenticateResult::Refused;
        }
        let (access, grant) = match self
            .store
            .lookup_active_access_token(&crypto::sha256_hex(token), self.clock.now())
            .await
        {
            Ok(Some(pair)) => pair,
            Ok(None) => return AuthenticateResult::Refused,
            Err(error) => return AuthenticateResult::Unavailable(Error::new(error)),
        };
        if !crypto::equal(&access.resource, resource) {
            return AuthenticateResult::Refused;
        }
        match self.authorizer.check_grant(&grant, &access, request).await {
            GrantCheck::Allow(mut principal) if principal.token_kind == TokenKind::Access => {
                // A policy check can further restrict a narrowed token, never expand it.
                principal.scopes.retain(|s| access.scopes.contains(s));
                AuthenticateResult::Authenticated(principal)
            }
            GrantCheck::Allow(_) | GrantCheck::Deny => AuthenticateResult::Refused,
            GrantCheck::Unavailable(error) => AuthenticateResult::Unavailable(error),
        }
    }
}
