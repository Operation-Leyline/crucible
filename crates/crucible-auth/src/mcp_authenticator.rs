use axum::http::{StatusCode, header, request::Parts};
use axum::response::IntoResponse;
use crucible_server_runtime_rust::endpoint::{EndpointAdmission, EndpointGuard};
use crucible_server_runtime_rust::mcp::McpAuthorization;
use crucible_server_runtime_rust::{Context, Hook, operation::AuthScheme};
use serde_json::Value;

use crate::{AuthError, AuthenticateResult, Authenticator, JwtAuthenticator, TokenKind};

/// Access-token admission confined to the MCP endpoint. Does not install API middleware.
pub struct McpAuthenticator {
    resource: String,
    authenticators: Vec<JwtAuthenticator>,
    required_scope: String,
    allow_unbound: bool,
}

impl McpAuthenticator {
    /// Requires access-token verifiers, an MCP resource URL and a service-owned scope.
    /// Audience binding is required unless explicitly relaxed for Cognito compatibility.
    pub fn new(
        resource: impl Into<String>,
        authenticators: Vec<JwtAuthenticator>,
        required_scope: impl Into<String>,
    ) -> Result<Self, AuthError> {
        let resource = resource.into();
        let required_scope = required_scope.into();
        if authenticators.is_empty() || authenticators.iter().any(|a| !a.mcp_access_policy()) {
            return Err(AuthError::Configuration(
                "MCP requires Authorization-header access-token authenticators".into(),
            ));
        }
        validate_scope(&required_scope)?;
        Ok(Self {
            resource,
            authenticators,
            required_scope,
            allow_unbound: false,
        })
    }

    /// Permit tokens without `aud` using client_id allowlists and the service-owned scope.
    /// Present audiences must still equal the MCP resource. This is not RFC 8707 binding.
    pub fn allow_unbound_cognito_tokens(mut self) -> Self {
        self.allow_unbound = true;
        self
    }
}

impl EndpointGuard for McpAuthenticator {
    fn admit<'a>(&'a self, request: &'a Parts) -> Hook<'a, EndpointAdmission> {
        Hook::wait(async move {
            let mut unavailable = false;
            for authenticator in &self.authenticators {
                match authenticator
                    .authenticate(request, &AuthScheme::Bearer)
                    .await
                {
                    AuthenticateResult::Refused => continue,
                    AuthenticateResult::Unavailable(_) => {
                        // An issuer outage must not prevent another issuer accepting its token.
                        unavailable = true;
                    }
                    AuthenticateResult::Authenticated(principal) => {
                        let audience_matches = match principal.claims.get("aud") {
                            None => self.allow_unbound,
                            Some(Value::String(audience)) => *audience == self.resource,
                            // RFC 7519 4.1.3: a single audience may also be a
                            // one-member array. A token for several audiences
                            // is refused: any of them could replay it here.
                            Some(Value::Array(audiences)) => matches!(
                                audiences.as_slice(),
                                [Value::String(audience)] if *audience == self.resource
                            ),
                            Some(_) => false,
                        };
                        if principal.token_kind != TokenKind::Access || !audience_matches {
                            continue;
                        }
                        return admission(
                            request,
                            AuthenticateResult::Authenticated(principal),
                            std::slice::from_ref(&self.required_scope),
                        );
                    }
                }
            }
            if unavailable {
                return unavailable_response();
            }
            admission(
                request,
                AuthenticateResult::Refused,
                std::slice::from_ref(&self.required_scope),
            )
        })
    }
}

pub(crate) fn validate_scope(required_scope: &str) -> Result<(), AuthError> {
    // A built-in scope such as openid cannot distinguish this service from another.
    if !required_scope
        .split_once('/')
        .is_some_and(|(server, scope)| !server.is_empty() && !scope.is_empty())
        || !required_scope
            .bytes()
            .all(|b| b == 0x21 || (0x23..=0x5b).contains(&b) || (0x5d..=0x7e).contains(&b))
    {
        return Err(AuthError::Configuration(
            "MCP requires a service-owned resource-server scope (identifier/scope)".into(),
        ));
    }
    Ok(())
}

fn unavailable_response() -> EndpointAdmission {
    EndpointAdmission::Respond(StatusCode::SERVICE_UNAVAILABLE.into_response())
}

pub(crate) fn admission(
    request: &Parts,
    result: AuthenticateResult,
    scopes: &[String],
) -> EndpointAdmission {
    let (status, error) = match result {
        AuthenticateResult::Unavailable(_) => return unavailable_response(),
        AuthenticateResult::Authenticated(principal)
            if principal.token_kind == TokenKind::Access =>
        {
            if scopes.iter().all(|scope| principal.scopes.contains(scope)) {
                Context::current().set_attribute(principal);
                return EndpointAdmission::Admit;
            }
            (StatusCode::FORBIDDEN, Some("insufficient_scope"))
        }
        _ => (
            StatusCode::UNAUTHORIZED,
            request
                .headers
                .contains_key(header::AUTHORIZATION)
                .then_some("invalid_token"),
        ),
    };
    let scopes = scopes.iter().map(String::as_str).collect::<Vec<_>>();
    let challenge = crate::bearer_challenge::bearer_challenge(error, &scopes);
    EndpointAdmission::Respond((status, [(header::WWW_AUTHENTICATE, challenge)]).into_response())
}

impl McpAuthorization for McpAuthenticator {
    fn resource(&self) -> &str {
        &self.resource
    }
    fn authorization_servers(&self) -> Vec<&str> {
        self.authenticators
            .iter()
            .map(JwtAuthenticator::issuer)
            .collect()
    }
    fn required_scopes(&self) -> Vec<&str> {
        vec![&self.required_scope]
    }
}
