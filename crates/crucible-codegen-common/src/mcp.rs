//! Shared MCP descriptor emission from an already selected audience.
use crate::json_schema;
use crucible_ir::ir::{ResponseMode, Service, Shape};
use crucible_ir::{Diagnostics, ShapeId};
use std::collections::BTreeSet;

fn literal(value: &str) -> String {
    format!("{value:?}")
}

pub fn emit(
    service: &Service,
    strict: &BTreeSet<ShapeId>,
    diagnostics: &mut Diagnostics,
    runtime: &str,
) -> String {
    let mut out = String::from(
        "\n/// MCP tools for the selected audience.\n#[allow(dead_code)]\npub static MCP_TOOLS: &[::crucible_server_runtime_rust::__generated::mcp::ToolDescriptor] = &[\n",
    );
    out = out.replace("::crucible_server_runtime_rust::__generated::mcp", runtime);
    let mut operations: Vec<_> = service.operations.iter().collect();
    operations.sort_by(|a, b| a.name().cmp(b.name()));
    for op in operations {
        // A tool returns one JSON result and cannot carry a server stream.
        if op.response_mode == ResponseMode::ServerStream {
            if op.mcp.is_some() {
                diagnostics.push(
                    &op.id,
                    "mcp.streaming: an MCP tool must return a single result",
                );
            }
            continue;
        }
        // An agent has no third-party signature to send (decision 81).
        if op.sender.is_some() {
            continue;
        }
        if op.mcp_name().len() > 128 {
            diagnostics.push(&op.id,"mcp.invalid_tool_name: tool names must contain 1-128 ASCII letters, digits, underscore, hyphen, or dot");
            continue;
        }
        let errors = op
            .errors
            .iter()
            .map(|id| {
                let message = service
                    .shape(id)
                    .expect("lowered error")
                    .members()
                    .into_iter()
                    .find(|m| m.name == "message")
                    .map_or_else(
                        || "None".to_owned(),
                        |m| format!("Some({})", literal(&m.name)),
                    );
                format!(
                    "{runtime}::ToolError {{ name: {}, message_member: {message} }}",
                    literal(match service.shape(id).expect("lowered error") {
                        Shape::Structure(s) => &s.error.as_ref().expect("error metadata").wire_code,
                        _ => unreachable!("lowered error structure"),
                    })
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        // An agent reads the tool description as text: doc links (decision
        // 80) are their names.
        let mut description = op
            .notes
            .prose(op.docs.as_deref())
            .map(|docs| crate::doc_links::render(service, &docs, str::to_owned, |_| None))
            .unwrap_or_default();
        // What the caller must hold, so an agent knows before it calls
        // (docs/permissions.md §6.3); the External projection names no
        // internal permission.
        if let Some(requirements) = crate::permissions::requirement_paragraph(service, op, false) {
            if !description.is_empty() {
                description.push_str("\n\n");
            }
            description.push_str(&requirements);
        }
        if let Some(granted) = crate::roles::granted_by_paragraph(service, op, false) {
            if !description.is_empty() {
                description.push_str("\n\n");
            }
            description.push_str(&granted);
        }
        if let Some(pagination) = &op.paginated {
            if !description.is_empty() {
                description.push_str("\n\n");
            }
            description.push_str(&format!(
                "Pagination: pass the output `{}` cursor as input `{}` to fetch the next page.",
                pagination.output_token, pagination.input_token
            ));
        }
        let mut input = json_schema::standalone(service, op.input.as_ref());
        // Runtime strict_inputs is a producer option, beyond the model contract.
        // Reflect it in tool inputs so projection cannot discard unknown fields
        // before the normal strict decoder has a chance to reject them.
        if op.input.as_ref().is_some_and(|id| strict.contains(id)) {
            input["additionalProperties"] = false.into();
        }
        for id in strict {
            if let Some(definition) = input["$defs"].get_mut(json_schema::key(id)) {
                definition["additionalProperties"] = false.into();
            }
        }
        let output = json_schema::standalone(service, op.output.as_ref());
        let tool = op.mcp.as_ref();
        let destructive = tool.and_then(|m| m.destructive).unwrap_or(!op.readonly);
        out.push_str(&format!(
            "    {runtime}::ToolDescriptor::new({}, {}, {}).with_description({}).with_output_schema(Some({})).with_read_only({}).with_idempotent({}).with_destructive({destructive}).with_errors(&[{errors}])",
            literal(op.mcp_name()), literal(op.name()), literal(&input.to_string()),
            literal(&description), literal(&output.to_string()), op.readonly,
            op.idempotent || op.idempotency_token.is_some()));
        if let Some(tool) = tool {
            out.push_str(&format!(".with_annotated(true).with_title({:?}).with_open_world({:?}).with_required_scope({:?})",
                tool.title, tool.open_world, tool.scope));
        }
        out.push_str(",\n");
    }
    out.push_str("];\n");
    out
}
