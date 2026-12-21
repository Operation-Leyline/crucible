/// Failure of an MCP-only handler.
#[derive(Debug)]
pub enum ToolCallError {
    /// Both fields are public. Supply only client-safe text.
    Tool { name: String, message: String },
    /// The detail is never echoed to the caller.
    InvalidArguments(String),
    /// Use Unauthenticated or Forbidden for an HTTP refusal.
    Refusal(crate::FrameworkError),
    /// Diagnostic cause for the service log only.
    Internal(crate::Error),
}
