use super::{ToolCallError, ToolContext};
use serde_json::Value;

/// Handler for a service-defined tool with no modeled operation.
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
pub trait CustomToolHandler: crate::MaybeSendSync + 'static {
    async fn call(&self, ctx: ToolContext, arguments: Value) -> Result<Value, ToolCallError>;
}
