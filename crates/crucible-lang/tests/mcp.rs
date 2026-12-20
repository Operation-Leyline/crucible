use std::path::{Path, PathBuf};

use crucible_ir::ir::McpTool;
use crucible_ir::{Diagnostics, snapshot, validate};
use crucible_lang::load_service;

fn model(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/models")
        .join(name)
}

#[test]
fn bare_and_named_annotations_survive_snapshots() {
    let service = load_service(&model("mcp-annotations")).unwrap();
    let frozen = snapshot::write(&service, "test");
    let restored = snapshot::read(&frozen).unwrap();
    let op = |name: &str| {
        restored
            .operations
            .iter()
            .find(|op| op.name() == name)
            .unwrap()
    };
    assert_eq!(op("Lookup").mcp, Some(McpTool::default()));
    assert_eq!(op("Lookup").mcp_name(), "Lookup");
    assert_eq!(op("Other").mcp, None);
    assert_eq!(
        op("Store").mcp,
        Some(McpTool {
            name: Some("store.v1-2_3".into()),
            title: Some("Store Item".into()),
            destructive: Some(false),
            open_world: Some(true),
            scope: Some("items:write".into())
        })
    );
    assert_eq!(snapshot::write(&restored, "test"), frozen);
}

#[test]
fn old_snapshots_refreeze_without_new_fields() {
    let service = load_service(&model("sender-signed")).unwrap();
    let frozen = snapshot::write(&service, "test");
    assert!(!frozen.contains("\"mcp\""));
    assert_eq!(
        snapshot::write(&snapshot::read(&frozen).unwrap(), "test"),
        frozen
    );
}

#[test]
fn collects_annotation_and_ir_errors() {
    let errors = load_service(&model("mcp-refusals")).unwrap_err();
    for message in [
        "mcp.internal:",
        "mcp.sender:",
        "mcp.streaming:",
        "mcp.name: tool names",
        "mcp.name: tool name `Existing`",
        "mcp.scope:",
        "`@mcp` applies to operations only",
    ] {
        assert!(errors.contains(message), "{errors}");
    }
    assert_eq!(errors.matches("`@mcp` takes").count(), 4, "{errors}");
}

#[test]
fn internal_service_rejects_annotated_operations() {
    let mut package = crucible_lang::load_package(&model("mcp-annotations")).unwrap();
    for file in &mut package.files {
        file.text = file.text.replace("service Tools", "internal service Tools");
    }
    let errors = crucible_lang::compile(&package, None).render();
    assert_eq!(errors.matches("mcp.internal:").count(), 2, "{errors}");
}

#[test]
fn validates_name_and_scope_boundaries_and_two_explicit_aliases() {
    let mut service = load_service(&model("mcp-annotations")).unwrap();
    let mut check = |name: &str, scope: &str| {
        let tool = service
            .operations
            .iter_mut()
            .find(|op| op.name() == "Lookup")
            .unwrap()
            .mcp
            .as_mut()
            .unwrap();
        tool.name = Some(name.into());
        tool.scope = Some(scope.into());
        let mut errors = Diagnostics::default();
        validate::service(&service, &mut errors);
        errors.to_string()
    };
    assert!(check(&"A".repeat(128), "!#[]~").is_empty());
    for name in ["", &"a".repeat(129), "é", "a/b", "store.v1-2_3"] {
        assert!(check(name, "ok").contains("mcp.name:"), "{name}");
    }
    for scope in ["", "a b", "a\tb", "a\nb", "é", "\"", "\\", "\x7f"] {
        assert!(check("valid", scope).contains("mcp.scope:"), "{scope:?}");
    }
}

#[test]
fn distinct_ids_cannot_share_an_unannotated_fallback_name() {
    let mut service = load_service(&model("mcp-annotations")).unwrap();
    let mut other = service
        .operations
        .iter()
        .find(|op| op.name() == "Other")
        .unwrap()
        .clone();
    other.id = crucible_ir::ShapeId::new("another.namespace", "Other");
    service.operations.push(other);
    let mut errors = Diagnostics::default();
    validate::service(&service, &mut errors);
    assert!(errors.to_string().contains("mcp.name: tool name `Other`"));
}
