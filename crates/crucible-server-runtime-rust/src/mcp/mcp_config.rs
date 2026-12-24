use super::{
    AuthorizationServerMetadata, McpAuthorization, McpCors, ToolAccessPolicy, ToolDescriptor,
    ToolOverrides,
};
use crate::endpoint::EndpointGuard;
use crate::{MaybeSendSync, Operation};
use std::collections::{BTreeMap, BTreeSet};

trait Filter: Fn(&ToolDescriptor) -> bool + MaybeSendSync {}
impl<F: Fn(&ToolDescriptor) -> bool + MaybeSendSync> Filter for F {}

/// Endpoint settings for the MCP tools carried by generated service metadata.
pub struct McpConfig {
    pub(super) custom: Vec<super::CustomTool>,
    all: bool,
    annotated: bool,
    allowed: BTreeSet<String>,
    denied: BTreeSet<String>,
    overrides: BTreeMap<&'static str, ToolOverrides>,
    filters: Vec<Box<dyn Filter>>,
    pub(super) policy: Option<Box<dyn ToolAccessPolicy>>,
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
    pub(crate) root_resource_metadata: bool,
}

impl Default for McpConfig {
    fn default() -> Self {
        Self::new()
    }
}

impl McpConfig {
    /// Start with no exposed operations.
    pub fn new() -> Self {
        Self {
            custom: Vec::new(),
            all: false,
            annotated: false,
            allowed: BTreeSet::new(),
            denied: BTreeSet::new(),
            overrides: BTreeMap::new(),
            filters: Vec::new(),
            policy: None,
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
            root_resource_metadata: false,
        }
    }
    /// Register a tool independently of generated operation selection.
    pub fn custom_tool(mut self, tool: super::CustomTool) -> Self {
        self.custom.push(tool);
        self
    }

    /// Include operations marked with `@mcp`.
    pub fn allow_annotated(mut self) -> Self {
        self.annotated = true;
        self
    }

    /// Include every generated external tool, as in 0.10.x.
    pub fn allow_all_external(mut self) -> Self {
        self.all = true;
        self
    }

    /// Include one generated operation by marker type.
    pub fn tool<O: Operation>(self) -> Self {
        self.allow_operations([O::INFO.name])
    }

    /// Include one operation and override its modeled tool settings.
    pub fn tool_with<O: Operation>(mut self, settings: ToolOverrides) -> Self {
        self.overrides.insert(O::INFO.name, settings);
        self.tool::<O>()
    }

    /// Include modeled operation names (before tool renaming).
    pub fn allow_operations(mut self, names: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.allowed.extend(names.into_iter().map(Into::into));
        self
    }

    /// Exclude operation names regardless of builder order.
    pub fn deny_operations(mut self, names: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.denied.extend(names.into_iter().map(Into::into));
        self
    }

    /// Keep only enabled tools whose effective descriptors pass this predicate.
    pub fn filter(
        mut self,
        predicate: impl Fn(&ToolDescriptor) -> bool + MaybeSendSync + 'static,
    ) -> Self {
        self.filters.push(Box::new(predicate));
        self
    }

    pub fn tool_access_policy(mut self, policy: impl ToolAccessPolicy) -> Self {
        self.policy = Some(Box::new(policy));
        self
    }

    pub(super) fn select(
        &self,
        descriptors: &[ToolDescriptor],
    ) -> Result<Vec<ToolDescriptor>, String> {
        let missing: Vec<_> = self
            .allowed
            .iter()
            .filter(|name| !descriptors.iter().any(|d| d.operation == *name))
            .collect();
        if !missing.is_empty() {
            return Err(format!(
                "MCP operations {missing:?} unavailable in MCP_TOOLS (unknown, internal, @sender or ServerStream)"
            ));
        }
        let mut selected = Vec::new();
        for d in descriptors {
            if self.denied.contains(d.operation)
                || !(self.all
                    || self.annotated && d.annotated
                    || self.allowed.contains(d.operation))
            {
                continue;
            }
            let mut d = d.clone();
            if let Some(o) = self.overrides.get(d.operation) {
                d.name = o.name.unwrap_or(d.name);
                d.title = o.title.or(d.title);
                d.destructive = o.destructive.unwrap_or(d.destructive);
                d.open_world = o.open_world.or(d.open_world);
                d.required_scope = o.required_scope.or(d.required_scope);
            }
            if self.filters.iter().all(|keep| keep(&d)) {
                if d.required_scope
                    .is_some_and(|s| !super::oauth_discovery::valid_scope(s))
                {
                    return Err(format!("invalid MCP OAuth scope for {}", d.operation));
                }
                selected.push(d);
            }
        }
        Ok(selected)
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
    /// Also serve the protected resource metadata at the host's root,
    /// `/.well-known/oauth-protected-resource`, where MCP clients look last.
    /// Requires `authorization`. Leave it off when the host's root is a
    /// protected resource of its own: RFC 9728 gives it that address.
    pub fn root_resource_metadata(mut self) -> Self {
        self.root_resource_metadata = true;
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
