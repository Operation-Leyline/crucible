/// Presentation and scope overrides for one generated operation.
/// Omitted fields retain their modeled values.
#[derive(Default)]
pub struct ToolOverrides {
    pub name: Option<&'static str>,
    pub title: Option<&'static str>,
    pub destructive: Option<bool>,
    pub open_world: Option<bool>,
    pub required_scope: Option<&'static str>,
}
