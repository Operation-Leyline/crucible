use crucible_codegen_rust::{Options, generate};
mod common;

fn emit(model: &str) -> Result<String, crucible_ir::Diagnostics> {
    let service = common::load(model);
    generate(
        &service,
        &Options {
            mcp: true,
            ..Options::default()
        },
    )
}
#[test]
fn static_descriptors_match_golden() {
    let code = emit("weather").unwrap();
    assert!(code.contains("Some(MCP_TOOLS),"));
    let descriptors = code
        .split("    /// MCP tools for the selected audience.")
        .nth(1)
        .unwrap();
    let metadata = code
        .split("    /// The service, as the framework sees it.")
        .nth(1)
        .unwrap()
        .split("    /// Registers implementations")
        .next()
        .unwrap();
    let snapshot = format!("{metadata}{descriptors}");
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/mcp.rs");
    if std::env::var_os("CRUCIBLE_BLESS").is_some() {
        std::fs::write(&path, &snapshot).unwrap();
    }
    assert_eq!(snapshot, std::fs::read_to_string(path).unwrap());
}
#[test]
fn tool_name_diagnostics_are_collected() {
    let diagnostics = emit("mcp-tool-names").unwrap_err();
    assert_eq!(diagnostics.len(), 2);
    assert!(
        diagnostics
            .iter()
            .all(|d| d.message.starts_with("mcp.invalid_tool_name:"))
    );
}

#[test]
fn strict_inputs_remain_strict_after_external_projection() {
    let service = common::load("weather");
    let code = generate(
        &service,
        &Options {
            mcp: true,
            strict_inputs: true,
            ..Options::default()
        },
    )
    .unwrap();
    let descriptors = code.split("pub static MCP_TOOLS").nth(1).unwrap();
    let get = descriptors
        .lines()
        .find(|l| l.contains("ToolDescriptor::new(\"GetCity\""))
        .unwrap();
    let literal = get
        .split(r#""GetCity", "GetCity", "#)
        .nth(1)
        .unwrap()
        .split(").with_description(")
        .next()
        .unwrap();
    let text: String = serde_json::from_str(literal).unwrap();
    let schema: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(schema["additionalProperties"], false);
    assert_eq!(
        schema["$defs"]["example.weather.GetCityInput"]["additionalProperties"],
        false
    );
}
#[test]
fn server_keeps_internal_api_but_descriptors_use_external_projection() {
    let code = emit("internal").unwrap();
    assert!(code.contains("pub trait SecretOperation"));
    let descriptors = code.split("pub static MCP_TOOLS").nth(1).unwrap();
    assert!(!descriptors.contains("Secret"));
    assert!(!descriptors.contains("privateValue"));
}

#[test]
fn explicit_destructive_wins_even_on_a_read_and_streams_are_diagnosed() {
    let mut service = common::load("server-stream");
    for op in &mut service.operations {
        op.mcp = Some(crucible_ir::ir::McpTool {
            destructive: Some(true),
            ..Default::default()
        });
    }
    let mut diagnostics = crucible_ir::Diagnostics::default();
    let code = crucible_codegen_common::mcp::emit(
        &service,
        &Default::default(),
        &mut diagnostics,
        "runtime",
    );
    assert_eq!(diagnostics.len(), 2);
    assert!(
        diagnostics
            .iter()
            .all(|d| d.message.starts_with("mcp.streaming:"))
    );
    assert_eq!(code.matches("ToolDescriptor::new").count(), 1);
    assert!(code.contains(".with_read_only(true)"));
    assert!(code.contains(".with_destructive(true)"));
}
