use axum::http::{header, request::Parts};
use crucible_server_runtime_rust::Hook;
use crucible_server_runtime_rust::endpoint::{EndpointAdmission, EndpointGuard};
use crucible_server_runtime_rust::mcp::McpAuthorization;

use crate::bearer_token::bearer_token;
use crate::mcp_authenticator::{admission, validate_scope};
use crate::{AuthError, AuthenticateResult, BearerTokenVerifier};

/// MCP admission and protected-resource discovery for opaque access tokens.
pub struct OpaqueMcpAuthenticator<V> {
    resource: String,
    verifier: V,
    servers: Vec<String>,
    scopes: Vec<String>,
}

impl<V: BearerTokenVerifier> OpaqueMcpAuthenticator<V> {
    /// Require every listed service-owned scope. Install with `McpConfig::authorization`
    /// to validate public URLs and publish protected-resource metadata.
    pub fn new(
        resource: impl Into<String>,
        verifier: V,
        authorization_servers: impl IntoIterator<Item = impl Into<String>>,
        required_scopes: impl IntoIterator<Item = impl Into<String>>,
    ) -> Result<Self, AuthError> {
        let servers: Vec<_> = authorization_servers.into_iter().map(Into::into).collect();
        let mut scopes: Vec<_> = required_scopes.into_iter().map(Into::into).collect();
        if servers.is_empty() || scopes.is_empty() {
            return Err(AuthError::Configuration(
                "MCP requires at least one issuer and scope".into(),
            ));
        }
        scopes.sort();
        scopes.dedup();
        for scope in &scopes {
            validate_scope(scope)?;
        }
        Ok(Self {
            resource: resource.into(),
            verifier,
            servers,
            scopes,
        })
    }
}

impl<V: BearerTokenVerifier> EndpointGuard for OpaqueMcpAuthenticator<V> {
    fn admit<'a>(&'a self, request: &'a Parts) -> Hook<'a, EndpointAdmission> {
        Hook::wait(async move {
            let result = match bearer_token(request, &header::AUTHORIZATION) {
                Some(token) => self.verifier.verify(token, &self.resource, request).await,
                None => AuthenticateResult::Refused,
            };
            admission(request, result, &self.scopes)
        })
    }
}

impl<V: BearerTokenVerifier> McpAuthorization for OpaqueMcpAuthenticator<V> {
    fn resource(&self) -> &str {
        &self.resource
    }
    fn authorization_servers(&self) -> Vec<&str> {
        self.servers.iter().map(String::as_str).collect()
    }
    fn required_scopes(&self) -> Vec<&str> {
        self.scopes.iter().map(String::as_str).collect()
    }
}
