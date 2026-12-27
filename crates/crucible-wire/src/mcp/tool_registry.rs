use super::ToolDescriptor;
use serde_json::{Value, json};
use std::collections::BTreeMap;

struct Tool<D> {
    descriptor: D,
    project: bool,
    input: Value,
    output: Option<Value>,
    input_validator: jsonschema::Validator,
    output_validator: Option<jsonschema::Validator>,
}

/// Parsed descriptions and compiled validators, reusable by other MCP transports.
/// Dispatch uses the descriptor's operation name through the normal service pipeline.
pub struct ToolRegistry<D = &'static ToolDescriptor> {
    tools: BTreeMap<String, Tool<D>>,
    list: Value,
}

impl ToolRegistry {
    pub fn new(descriptors: &'static [ToolDescriptor]) -> Result<Self, String> {
        Self::from_descriptors(descriptors)
    }
    pub fn descriptor(&self, name: &str) -> Option<&'static ToolDescriptor> {
        self.tools.get(name).map(|t| t.descriptor)
    }
}

impl<D: std::borrow::Borrow<ToolDescriptor>> ToolRegistry<D> {
    #[doc(hidden)]
    pub fn from_descriptors(descriptors: impl IntoIterator<Item = D>) -> Result<Self, String> {
        Self::from_entries(descriptors.into_iter().map(|item| {
            let listing = item.borrow().listing()?;
            Ok((item, listing, true))
        }))
    }
    #[doc(hidden)]
    pub fn descriptors(&self) -> impl Iterator<Item = &ToolDescriptor> {
        self.tools.values().map(|t| t.descriptor.borrow())
    }
    #[doc(hidden)]
    pub fn get(&self, name: &str) -> Option<&ToolDescriptor> {
        self.tools.get(name).map(|t| t.descriptor.borrow())
    }
}

impl ToolDescriptor {
    #[doc(hidden)]
    pub fn listing(&self) -> Result<Value, String> {
        let input: Value = serde_json::from_str(self.input_schema).map_err(|e| e.to_string())?;
        let mut value = json!({"name":self.name, "description":self.description, "inputSchema":input,
            "annotations":{"readOnlyHint":self.read_only,"idempotentHint":self.idempotent,"destructiveHint":self.destructive}});
        if let Some(title) = self.title {
            value["title"] = title.into();
        }
        if let Some(open_world) = self.open_world {
            value["annotations"]["openWorldHint"] = open_world.into();
        }
        if let Some(output) = self.output_schema {
            value["outputSchema"] = serde_json::from_str(output).map_err(|e| e.to_string())?;
        }
        Ok(value)
    }
}

impl<D> ToolRegistry<D> {
    /// Only generated bindings need projection to the External audience.
    #[doc(hidden)]
    pub fn from_entries(
        entries: impl IntoIterator<Item = Result<(D, Value, bool), String>>,
    ) -> Result<Self, String> {
        let mut tools = BTreeMap::new();
        let mut listings = BTreeMap::new();
        for entry in entries {
            let (item, listing, project) = entry?;
            let name = listing["name"].as_str().unwrap_or_default();
            if name.is_empty()
                || name.len() > 128
                || !name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
            {
                return Err(format!("invalid MCP tool name {name:?}"));
            }
            let input = listing["inputSchema"].clone();
            if input["type"] != "object" {
                return Err("MCP inputSchema must have type object".into());
            }
            let output = listing.get("outputSchema").cloned();
            if output.as_ref().is_some_and(|s| s["type"] != "object") {
                return Err("MCP outputSchema must have type object".into());
            }
            // Only a modelled tool's arguments become the model's types; a
            // custom tool reads its own JSON.
            let input_validator = validator(&input, project).map_err(|e| e.to_string())?;
            let output_validator = output
                .as_ref()
                .map(|schema| validator(schema, false))
                .transpose()
                .map_err(|e| e.to_string())?;
            let tool = Tool {
                descriptor: item,
                project,
                input,
                output,
                input_validator,
                output_validator,
            };
            if tools.insert(name.to_owned(), tool).is_some() {
                return Err(format!("duplicate MCP tool {name}"));
            }
            listings.insert(name.to_owned(), listing);
        }
        let list = json!({"tools": listings.into_values().collect::<Vec<_>>()});
        Ok(Self { tools, list })
    }

    pub fn list(&self) -> &Value {
        &self.list
    }
    #[doc(hidden)]
    pub fn entries(&self) -> impl Iterator<Item = &D> {
        self.tools.values().map(|t| &t.descriptor)
    }
    #[doc(hidden)]
    pub fn entry(&self, name: &str) -> Option<&D> {
        self.tools.get(name).map(|t| &t.descriptor)
    }
    pub fn arguments(&self, name: &str, arguments: Value) -> Result<Value, String> {
        let tool = self.tools.get(name).ok_or("unknown tool")?;
        tool.input_validator
            .validate(&arguments)
            .map_err(|e| schema_failure(&tool.input, &e))?;
        Ok(if tool.project {
            project(&tool.input, &tool.input, arguments)
        } else {
            arguments
        })
    }
    /// Publish only the External document members and enforce the advertised schema.
    pub fn output(&self, name: &str, output: Value) -> Result<Value, String> {
        let tool = self.tools.get(name).ok_or("unknown tool")?;
        let output = match &tool.output {
            Some(schema) if tool.project => project(schema, schema, output),
            _ => output,
        };
        // A validator is compiled exactly when there is an output schema.
        if let (Some(validator), Some(schema)) = (&tool.output_validator, &tool.output) {
            validator
                .validate(&output)
                .map_err(|e| schema_failure(schema, &e))?;
        }
        if !output.is_object() {
            return Err("structuredContent must be an object".into());
        }
        Ok(output)
    }
}

/// Where a value broke its schema and which keyword it broke. jsonschema's
/// own message quotes the value (`"hunter2" is not of type "integer"`), and
/// this text becomes a client's rejection or an internal error's logged
/// cause, where a `@sensitive` member's value must not appear. The location
/// is the instance path with every map key replaced (`[key]`): a key is
/// client data, and the schema cannot say whether it is sensitive. Declared
/// property names and list indexes come from the model and stay.
fn schema_failure(root: &Value, error: &jsonschema::ValidationError<'_>) -> String {
    let schema_path = error.schema_path.to_string();
    let keyword = match &error.kind {
        // Raised by the `type` keyword, which alone sees the number's format.
        jsonschema::error::ValidationErrorKind::Custom { message }
            if message == super::numeric_keywords::TOO_LARGE_FOR_FORMAT =>
        {
            "format"
        }
        _ => schema_path.rsplit('/').next().unwrap_or_default(),
    };
    let at = public_path(root, error.instance_path.as_str());
    let at = if at.is_empty() { "/" } else { at.as_str() };
    format!("{at} does not satisfy the schema's `{keyword}`")
}

/// `pointer` (an instance path, as a JSON Pointer) walked through `root`:
/// a segment the schema declares as a property, or an index into an array
/// schema's items, is kept; anything else (an `additionalProperties` key, or
/// a segment past where the schema can be followed) becomes `[key]`.
fn public_path(root: &Value, pointer: &str) -> String {
    let mut schema = Some(root);
    let mut out = String::new();
    for segment in pointer.split('/').skip(1) {
        let segment = segment.replace("~1", "/").replace("~0", "~");
        let step = schema.and_then(|schema| child(root, schema, &segment, 0));
        out.push('/');
        match step {
            Some((true, next)) => {
                out.push_str(&segment.replace('~', "~0").replace('/', "~1"));
                schema = Some(next);
            }
            Some((false, next)) => {
                out.push_str("[key]");
                schema = Some(next);
            }
            None => {
                out.push_str("[key]");
                schema = None;
            }
        }
    }
    out
}

/// The schema `segment` leads to from `schema`, and whether the segment is
/// the model's (a declared property or an array index) rather than the
/// client's (a map key). `$ref` and the alternatives of `anyOf`, `oneOf` and
/// `allOf` are followed; `depth` bounds a cycle of references.
fn child<'a>(
    root: &'a Value,
    schema: &'a Value,
    segment: &str,
    depth: usize,
) -> Option<(bool, &'a Value)> {
    if depth > 64 {
        return None;
    }
    if let Some(target) = schema["$ref"]
        .as_str()
        .and_then(|reference| reference.strip_prefix('#'))
        .and_then(|pointer| root.pointer(pointer))
    {
        return child(root, target, segment, depth + 1);
    }
    for keyword in ["anyOf", "oneOf", "allOf"] {
        if let Some(found) = schema[keyword]
            .as_array()
            .into_iter()
            .flatten()
            .find_map(|alternative| child(root, alternative, segment, depth + 1))
        {
            return Some(found);
        }
    }
    if let Some(property) = schema["properties"].get(segment) {
        return Some((true, property));
    }
    if schema["additionalProperties"].is_object() {
        return Some((false, &schema["additionalProperties"]));
    }
    if schema["items"].is_object() && segment.parse::<usize>().is_ok() {
        return Some((true, &schema["items"]));
    }
    None
}

fn validator(schema: &Value, finite_floats: bool) -> Result<jsonschema::Validator, String> {
    let (build_schema, has_rewritten_multiple) =
        super::numeric_keywords::prepare_schema_for_build(schema)?;
    let mut options = jsonschema::options();
    options
        .with_draft(jsonschema::Draft::Draft202012)
        .should_validate_formats(true);
    super::numeric_keywords::register(&mut options, has_rewritten_multiple, finite_floats);
    options.build(&build_schema).map_err(|e| e.to_string())
}

// Descriptors are a projection while generated server types retain internal
// members. Project JSON recursively so those members cannot enter or leave MCP.
fn project(root: &Value, schema: &Value, value: Value) -> Value {
    if let Some(reference) = schema["$ref"].as_str()
        && let Some(target) = reference.strip_prefix('#').and_then(|r| root.pointer(r))
    {
        return project(root, target, value);
    }
    if let Some(alternatives) = schema["anyOf"].as_array() {
        if value.is_null() {
            return value;
        }
        if let Some(schema) = alternatives.first() {
            return project(root, schema, value);
        }
    }
    if let Some(alternatives) = schema["oneOf"].as_array()
        && let Some(schema) = alternatives.iter().find(|s| {
            s["required"].as_array().is_some_and(|names| {
                names
                    .iter()
                    .all(|n| n.as_str().is_some_and(|n| value.get(n).is_some()))
            })
        })
    {
        return project(root, schema, value);
    }
    match value {
        Value::Object(object) => {
            if let Some(properties) = schema["properties"].as_object() {
                Value::Object(
                    object
                        .into_iter()
                        .filter_map(|(name, value)| {
                            properties
                                .get(&name)
                                .map(|s| (name, project(root, s, value)))
                        })
                        .collect(),
                )
            } else if schema["additionalProperties"].is_object() {
                Value::Object(
                    object
                        .into_iter()
                        .map(|(name, value)| {
                            (name, project(root, &schema["additionalProperties"], value))
                        })
                        .collect(),
                )
            } else {
                Value::Object(object)
            }
        }
        Value::Array(array) if schema["items"].is_object() => Value::Array(
            array
                .into_iter()
                .map(|v| project(root, &schema["items"], v))
                .collect(),
        ),
        value => value,
    }
}
