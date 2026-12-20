use crate::{Context, MaybeSendSync};

/// Decide visibility in list order, or for a single call target.
/// A missing decision denies access. Operation authorization still runs.
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
pub trait ToolAccessPolicy: MaybeSendSync + 'static {
    async fn visible_tools(&self, context: &Context, tools: &[super::ToolSummary<'_>])
    -> Vec<bool>;
}
