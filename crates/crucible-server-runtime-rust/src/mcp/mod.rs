//! Reusable MCP descriptors and JSON-RPC dispatch, served by a framework protocol.
#[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
mod authorization_server_metadata;
#[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
mod custom_tool;
#[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
mod custom_tool_handler;
mod mcp_authorization;
#[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
mod mcp_config;
#[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
mod mcp_cors;
#[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
mod mcp_protocol;
mod mcp_tool_call;
#[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
mod oauth_discovery;
#[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
mod registered_tool;
#[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
mod tool_access_policy;
#[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
mod tool_call_error;
#[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
mod tool_context;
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
#[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
pub use custom_tool::CustomTool;
#[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
pub use custom_tool_handler::CustomToolHandler;
pub use mcp_authorization::McpAuthorization;
#[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
pub use mcp_config::McpConfig;
#[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
pub use mcp_cors::McpCors;
#[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
pub(crate) use mcp_protocol::McpProtocol;
#[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
#[doc(hidden)]
pub use mcp_protocol::discovery_preflight;
pub use mcp_tool_call::McpToolCall;
#[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
pub use tool_access_policy::ToolAccessPolicy;
#[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
pub use tool_call_error::ToolCallError;
#[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
pub use tool_context::ToolContext;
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
