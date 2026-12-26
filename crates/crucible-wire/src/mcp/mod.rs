//! Static MCP contracts carried by generated service metadata.
#[cfg(feature = "mcp")]
mod exact_number;
#[cfg(feature = "mcp")]
mod numeric_keywords;
mod tool_descriptor;
mod tool_error;
#[cfg(feature = "mcp")]
mod tool_registry;
#[cfg(feature = "mcp")]
pub use tool_registry::ToolRegistry;

pub use tool_descriptor::ToolDescriptor;
pub use tool_error::ToolError;
