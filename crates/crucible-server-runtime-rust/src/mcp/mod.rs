//! Reusable MCP descriptors and JSON-RPC dispatch, served by a framework protocol.
#[cfg(feature = "mcp")]
mod authorization_server_metadata;
mod mcp_authorization;
#[cfg(feature = "mcp")]
mod mcp_config;
#[cfg(feature = "mcp")]
mod mcp_protocol;
#[cfg(feature = "mcp")]
mod oauth_discovery;

#[cfg(feature = "mcp")]
pub use authorization_server_metadata::AuthorizationServerMetadata;
#[cfg(feature = "mcp")]
pub use crucible_wire::mcp::ToolRegistry;
#[doc(hidden)]
pub use crucible_wire::mcp::{ToolDescriptor, ToolError};
// Retain these public paths for services using the original MCP API.
pub use crate::endpoint::{EndpointAdmission, EndpointGuard};
pub use mcp_authorization::McpAuthorization;
#[cfg(feature = "mcp")]
pub use mcp_config::McpConfig;
#[cfg(feature = "mcp")]
pub(crate) use mcp_protocol::McpProtocol;
