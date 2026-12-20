/// Generated once from the External audience of the lowered IR.
#[derive(Clone, Debug)]
#[non_exhaustive]
#[must_use]
pub struct ToolDescriptor {
    pub name: &'static str,
    pub operation: &'static str,
    /// True even for a bare `@mcp`.
    pub annotated: bool,
    pub title: Option<&'static str>,
    pub open_world: Option<bool>,
    /// Declared metadata only. The registry does not enforce OAuth scopes.
    pub required_scope: Option<&'static str>,
    pub description: &'static str,
    pub input_schema: &'static str,
    pub output_schema: Option<&'static str>,
    pub read_only: bool,
    pub idempotent: bool,
    pub destructive: bool,
    /// Only errors surviving External audience projection may be disclosed.
    pub errors: &'static [super::ToolError],
}

impl ToolDescriptor {
    /// Defaults to a potentially destructive mutation with no optional hints.
    pub const fn new(
        name: &'static str,
        operation: &'static str,
        input_schema: &'static str,
    ) -> Self {
        Self {
            name,
            operation,
            input_schema,
            description: "",
            output_schema: None,
            read_only: false,
            idempotent: false,
            destructive: true,
            errors: &[],
            annotated: false,
            title: None,
            open_world: None,
            required_scope: None,
        }
    }

    pub const fn with_description(mut self, value: &'static str) -> Self {
        self.description = value;
        self
    }

    pub const fn with_output_schema(mut self, value: Option<&'static str>) -> Self {
        self.output_schema = value;
        self
    }

    pub const fn with_read_only(mut self, value: bool) -> Self {
        self.read_only = value;
        self
    }

    pub const fn with_idempotent(mut self, value: bool) -> Self {
        self.idempotent = value;
        self
    }

    pub const fn with_destructive(mut self, value: bool) -> Self {
        self.destructive = value;
        self
    }

    pub const fn with_errors(mut self, value: &'static [super::ToolError]) -> Self {
        self.errors = value;
        self
    }

    pub const fn with_annotated(mut self, value: bool) -> Self {
        self.annotated = value;
        self
    }

    pub const fn with_title(mut self, value: Option<&'static str>) -> Self {
        self.title = value;
        self
    }

    pub const fn with_open_world(mut self, value: Option<bool>) -> Self {
        self.open_world = value;
        self
    }

    pub const fn with_required_scope(mut self, value: Option<&'static str>) -> Self {
        self.required_scope = value;
        self
    }
}
