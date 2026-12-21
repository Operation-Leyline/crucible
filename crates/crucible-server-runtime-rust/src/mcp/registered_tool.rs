use super::{CustomTool, ToolDescriptor, ToolSummary};

pub(super) enum RegisteredTool {
    Modeled(ToolDescriptor),
    Custom(CustomTool),
}

impl RegisteredTool {
    pub fn summary(&self) -> ToolSummary<'_> {
        match self {
            Self::Modeled(d) => d.into(),
            Self::Custom(tool) => tool.summary(),
        }
    }
    pub fn scope(&self) -> Option<&str> {
        match self {
            Self::Modeled(d) => d.required_scope,
            Self::Custom(tool) => tool.required_scope.as_deref(),
        }
    }
}
