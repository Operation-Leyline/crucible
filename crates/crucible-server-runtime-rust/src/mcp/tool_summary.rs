/// Effective MCP name and operation hints supplied to a visibility policy.
pub struct ToolSummary<'a> {
    pub name: &'a str,
    pub operation: Option<&'a str>,
    pub read_only: bool,
    pub destructive: bool,
}

impl From<&super::ToolDescriptor> for ToolSummary<'static> {
    fn from(d: &super::ToolDescriptor) -> Self {
        Self {
            name: d.name,
            operation: Some(d.operation),
            read_only: d.read_only,
            destructive: d.destructive,
        }
    }
}
