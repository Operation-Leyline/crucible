//! Reusable MCP descriptors and JSON-RPC dispatch, served by a framework protocol.
#[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
mod authorization_server_metadata;
mod mcp_authorization;
#[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
mod mcp_config;
#[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
mod mcp_cors;
#[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
mod mcp_protocol;
#[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
mod oauth_discovery;
#[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
mod tool_access_policy;
#[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
mod tool_overrides;
#[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
mod tool_summary;

#[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
pub use authorization_server_metadata::AuthorizationServerMetadata;
#[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
pub use crucible_wire::mcp::ToolRegistry;
#[doc(hidden)]
pub use crucible_wire::mcp::{ToolDescriptor, ToolError};
// Retain these public paths for services using the original MCP API.
pub use crate::endpoint::{EndpointAdmission, EndpointGuard};
pub use mcp_authorization::McpAuthorization;
#[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
pub use mcp_config::McpConfig;
#[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
pub use mcp_cors::McpCors;
#[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
pub(crate) use mcp_protocol::McpProtocol;
#[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
pub use tool_access_policy::ToolAccessPolicy;
#[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
pub use tool_overrides::ToolOverrides;
#[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
pub use tool_summary::ToolSummary;

#[derive(Clone)]
struct McpRequest(Option<http::HeaderValue>);

/// True during MCP admission and dispatch, including operation middleware.
pub fn is_mcp_request(context: &crate::Context) -> bool {
    context.attribute::<McpRequest>().is_some()
}
