use crucible_auth::{AuthenticateResult, Authenticator, Principal};
use crucible_server_runtime_rust::operation::AuthScheme;
use http::header::AUTHORIZATION;
use http::request::Parts;
use std::collections::HashMap;
use std::sync::Arc;

/// A bearer authenticator over a fixed table of opaque tokens, for tests
/// that are about what a principal may do rather than how its token is
/// verified: `Authorization: Bearer <token>` authenticates as the principal
/// registered for the token, and anything else is refused.
///
/// It reads the header as `JwtAuthenticator` does: one header, the `Bearer`
/// scheme in any case, one space, a token without whitespace.
#[derive(Clone, Debug, Default)]
pub struct StaticTokens {
    tokens: Arc<HashMap<String, Principal>>,
}

impl StaticTokens {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers `token` as `principal`'s credential.
    pub fn with(mut self, token: impl Into<String>, principal: Principal) -> Self {
        Arc::make_mut(&mut self.tokens).insert(token.into(), principal);
        self
    }

    /// The principal `token` authenticates as, if any.
    pub fn principal(&self, token: &str) -> Option<&Principal> {
        self.tokens.get(token)
    }
}

#[crucible_server_runtime_rust::async_trait]
impl Authenticator for StaticTokens {
    fn supports(&self, scheme: &AuthScheme) -> bool {
        matches!(scheme, AuthScheme::Bearer)
    }

    fn has_credentials(&self, request: &Parts, _: &AuthScheme) -> bool {
        request.headers.contains_key(AUTHORIZATION)
    }

    async fn authenticate(&self, request: &Parts, _: &AuthScheme) -> AuthenticateResult {
        let mut values = request.headers.get_all(AUTHORIZATION).iter();
        let (Some(value), None) = (values.next(), values.next()) else {
            return AuthenticateResult::Refused;
        };
        let token = value
            .to_str()
            .ok()
            .and_then(|value| value.split_once(' '))
            .filter(|(scheme, token)| {
                scheme.eq_ignore_ascii_case("Bearer")
                    && !token.is_empty()
                    && !token.contains(char::is_whitespace)
            })
            .map(|(_, token)| token);
        match token.and_then(|token| self.tokens.get(token)) {
            Some(principal) => AuthenticateResult::Authenticated(principal.clone()),
            None => AuthenticateResult::Refused,
        }
    }
}
