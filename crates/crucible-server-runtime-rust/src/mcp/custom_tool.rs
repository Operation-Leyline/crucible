use super::{CustomToolHandler, ToolSummary};
use serde_json::{Value, json};
use std::sync::Arc;

/// An explicitly registered MCP-only tool. The handler owns authorization
/// beyond the endpoint, visibility policy and required scope.
#[must_use]
pub struct CustomTool {
    name: String,
    title: Option<String>,
    description: String,
    input_schema: Value,
    output_schema: Option<Value>,
    read_only: bool,
    idempotent: bool,
    destructive: Option<bool>,
    open_world: Option<bool>,
    pub(super) required_scope: Option<String>,
    pub(super) max_output_bytes: Option<usize>,
    pub(super) handler: Arc<dyn CustomToolHandler>,
}

impl CustomTool {
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        input_schema: Value,
        handler: impl CustomToolHandler,
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            input_schema,
            handler: Arc::new(handler),
            title: None,
            output_schema: None,
            read_only: false,
            idempotent: false,
            destructive: None,
            open_world: None,
            required_scope: None,
            max_output_bytes: None,
        }
    }

    pub(super) fn summary(&self) -> ToolSummary<'_> {
        ToolSummary {
            name: &self.name,
            operation: None,
            read_only: self.read_only,
            destructive: self.destructive.unwrap_or(!self.read_only),
        }
    }

    pub(super) fn listing(&self) -> Result<Value, String> {
        if self
            .required_scope
            .as_deref()
            .is_some_and(|scope| !super::oauth_discovery::valid_scope(scope))
        {
            return Err(format!("invalid MCP OAuth scope for {}", self.name));
        }
        let mut value = json!({"name":self.name,"description":self.description,"inputSchema":self.input_schema,
        "annotations":{"readOnlyHint":self.read_only,"idempotentHint":self.idempotent,"destructiveHint":self.summary().destructive}});
        if let Some(title) = &self.title {
            value["title"] = title.clone().into();
        }
        if let Some(schema) = &self.output_schema {
            value["outputSchema"] = schema.clone();
        }
        if let Some(open) = self.open_world {
            value["annotations"]["openWorldHint"] = open.into();
        }
        Ok(value)
    }
    pub fn title(mut self, value: impl Into<String>) -> Self {
        self.title = Some(value.into());
        self
    }
    pub fn output_schema(mut self, value: Value) -> Self {
        self.output_schema = Some(value);
        self
    }
    pub fn read_only(mut self, value: bool) -> Self {
        self.read_only = value;
        self
    }
    pub fn idempotent(mut self, value: bool) -> Self {
        self.idempotent = value;
        self
    }
    pub fn destructive(mut self, value: bool) -> Self {
        self.destructive = Some(value);
        self
    }
    pub fn open_world(mut self, value: bool) -> Self {
        self.open_world = Some(value);
        self
    }
    pub fn required_scope(mut self, value: impl Into<String>) -> Self {
        self.required_scope = Some(value.into());
        self
    }
    pub fn max_output_bytes(mut self, value: usize) -> Self {
        self.max_output_bytes = Some(value);
        self
    }
}
