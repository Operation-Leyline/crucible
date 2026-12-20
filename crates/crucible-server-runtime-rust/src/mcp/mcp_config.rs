use super::{AuthorizationServerMetadata, McpAuthorization, McpCors};
use crate::endpoint::EndpointGuard;

/// Endpoint settings for the MCP tools carried by generated service metadata.
pub struct McpConfig {
    pub(crate) max_request_bytes: usize,
    pub(crate) max_output_bytes: usize,
    pub(crate) path: String,
    pub(crate) hosts: Option<Vec<String>>,
    pub(crate) cors: Option<McpCors>,
    pub(crate) origins: Vec<String>,
    pub(crate) any_origin: bool,
    pub(crate) guard: Option<Box<dyn EndpointGuard>>,
    pub(crate) authorization: Option<Box<dyn McpAuthorization>>,
    pub(crate) server_name: String,
    pub(crate) server_version: String,
    pub(crate) authorization_server: Option<AuthorizationServerMetadata>,
}

impl Default for McpConfig {
    fn default() -> Self {
        Self::new()
    }
}

impl McpConfig {
    pub fn new() -> Self {
        Self {
            max_request_bytes: 1024 * 1024,
            max_output_bytes: 1024 * 1024,
            path: "/mcp".into(),
            hosts: None,
            cors: None,
            origins: Vec::new(),
            any_origin: false,
            guard: None,
            authorization: None,
            server_name: String::new(),
            server_version: String::new(),
            authorization_server: None,
        }
    }
    /// Limit the complete JSON-RPC request envelope in bytes (default 1 MiB).
    pub fn max_request_bytes(mut self, bytes: usize) -> Self {
        self.max_request_bytes = bytes;
        self
    }
    /// Limit serialized tool output before and after External projection (default 1 MiB).
    pub fn max_output_bytes(mut self, bytes: usize) -> Self {
        self.max_output_bytes = bytes;
        self
    }
    pub fn path(mut self, path: impl Into<String>) -> Self {
        self.path = path.into();
        self
    }
    /// Require a single matching Host (case-insensitive, including any port).
    pub fn allowed_hosts(mut self, hosts: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.hosts = Some(hosts.into_iter().map(Into::into).collect());
        self
    }
    /// Handle browser preflight and expose responses to permitted origins.
    pub fn cors(mut self, cors: McpCors) -> Self {
        self.cors = Some(cors);
        self
    }
    pub fn allowed_origins(mut self, origins: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.origins = origins.into_iter().map(Into::into).collect();
        self
    }
    /// Explicit opt-in; service CORS `*` never enables this.
    pub fn allow_any_origin(mut self) -> Self {
        self.any_origin = true;
        self
    }
    pub fn endpoint_guard(mut self, guard: impl EndpointGuard) -> Self {
        self.guard = Some(Box::new(guard));
        self
    }
    /// Install access-token admission and derive protected-resource discovery.
    /// Combining this with `endpoint_guard` is rejected at service construction.
    pub fn authorization(mut self, authorization: impl McpAuthorization) -> Self {
        self.authorization = Some(Box::new(authorization));
        self
    }
    /// Serve an RFC 8414 authorization server metadata document at its
    /// well-known path, publicly and outside `endpoint_guard`: clients fetch it
    /// before they hold a token. When `authorization` derives protected-resource
    /// metadata, this issuer replaces the token issuers in `authorization_servers`.
    /// Opt-in; see docs/mcp.md.
    pub fn authorization_server_metadata(mut self, metadata: AuthorizationServerMetadata) -> Self {
        self.authorization_server = Some(metadata);
        self
    }
    pub fn server_info(mut self, name: impl Into<String>, version: impl Into<String>) -> Self {
        self.server_name = name.into();
        self.server_version = version.into();
        self
    }
}
