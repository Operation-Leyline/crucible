//! Streaming assets and wire metadata for the generated C and C++ clients.

use crucible_ir::ir::{ResponseMode, Service};
use serde_json::{Value, json};

/// Bundled C-compatible profile framing for both runtimes.
pub const RESPONSE_SSE: &str = include_str!("../runtime/response_sse.h");

/// Annotate stream operations in the native wire schema.
pub fn schema(service: &Service, field: impl Fn(&str) -> String) -> Value {
    let mut value = super::schema(service, field);
    for op in &service.operations {
        if op.response_mode == ResponseMode::ServerStream {
            value["operations"][op.name()]["responseMode"] = json!("server-stream");
        }
    }
    value
}
