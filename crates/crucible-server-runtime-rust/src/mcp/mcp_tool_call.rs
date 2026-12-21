/// Registered tool selected by an MCP call. Contains no caller payload.
#[derive(Clone, Debug, serde::Serialize)]
pub struct McpToolCall {
    pub name: String,
    pub custom: bool,
}
