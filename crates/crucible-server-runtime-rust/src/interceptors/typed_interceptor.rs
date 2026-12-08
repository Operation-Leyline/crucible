//! Hooks for one operation's concrete input and output types.

use crate::operation::Operation;
use crate::{Context, Error, MaybeSendSync, Prepare, Result};

/// An invocation extension that sees one operation's concrete input and output.
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
pub trait TypedInterceptor<O: Operation>: MaybeSendSync + 'static {
    async fn before(&self, input: &O::Input, context: &Context) -> Result<()> {
        let _ = (input, context);
        Ok(())
    }

    /// `output` is absent when the invocation failed or was answered directly.
    async fn after(&self, output: Option<&O::Output>, context: &Context) {
        let _ = (output, context);
    }

    /// Observes an invocation failure before `after(None, context)` runs.
    async fn failed(&self, error: &Error, context: &Context) {
        let _ = (error, context);
    }

    /// Observes a streaming body's termination or cancellation. `after` runs
    /// when the stream opens, with no single output value.
    fn stream_complete(&self, context: &Context, completion: &crate::StreamCompletion) {
        let _ = (context, completion);
    }

    fn prepare(&mut self, prepare: &Prepare<'_>) -> std::result::Result<(), String> {
        let _ = prepare;
        Ok(())
    }
}
