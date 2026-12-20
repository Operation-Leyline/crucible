use crate::Diagnostics;
use crate::ir::{Operation, ResponseMode, Service};
use std::collections::BTreeMap;

pub(super) fn operation(service: &Service, op: &Operation, diagnostics: &mut Diagnostics) {
    let Some(tool) = &op.mcp else { return };
    if service.internal || op.internal {
        diagnostics.push(
            &op.id,
            "mcp.internal: `@mcp` requires an external operation and service",
        );
    }
    if op.sender.is_some() {
        diagnostics.push(
            &op.id,
            "mcp.sender: a sender-signed operation cannot be an MCP tool",
        );
    }
    if op.response_mode == ResponseMode::ServerStream {
        diagnostics.push(
            &op.id,
            "mcp.streaming: an MCP tool must return a single result",
        );
    }
    let name = op.mcp_name();
    if !(1..=128).contains(&name.len())
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
    {
        diagnostics.push(&op.id, "mcp.name: tool names must contain 1-128 ASCII letters, digits, underscore, hyphen, or dot");
    }
    // RFC 6749 §3.3, one scope-token.
    if let Some(scope) = &tool.scope
        && (scope.is_empty()
            || !scope
                .bytes()
                .all(|b| matches!(b, 0x21 | 0x23..=0x5b | 0x5d..=0x7e)))
    {
        diagnostics.push(&op.id, "mcp.scope: expected a single nonempty OAuth scope token without spaces, quotes or backslashes");
    }
}

pub(super) fn names(service: &Service, diagnostics: &mut Diagnostics) {
    let mut names = BTreeMap::new();
    for op in &service.operations {
        // Internal CLI packages include internal operations under their fallback names.
        if op.sender.is_some() || op.response_mode == ResponseMode::ServerStream {
            continue;
        }
        if let Some(other) = names.insert(op.mcp_name(), op)
            && (op.mcp.is_some() || other.mcp.is_some())
        {
            diagnostics.push(
                &op.id,
                format!(
                    "mcp.name: tool name `{}` is also used by {}",
                    op.mcp_name(),
                    other.name()
                ),
            );
        }
    }
}
