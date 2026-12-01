use std::path::PathBuf;

use crucible_ir::{ShapeId, ir::Shape};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/models")
        .join(name)
}

#[test]
fn selective_classification_lowers_to_wire_values() {
    let service = crucible_lang::load_service(&fixture("retryable-reasons")).unwrap();
    let Some(Shape::Structure(conflict)) =
        service.shape(&ShapeId::new("example.retryable_reasons", "Conflict"))
    else {
        panic!("expected modeled conflict");
    };
    let info = conflict.error.as_ref().unwrap();
    assert_eq!(info.reason_member.as_deref(), Some("reason"));
    assert!(info.retryable.is_none());
    let retry = info.retryable_reasons.as_ref().unwrap();
    assert_eq!(
        retry.values,
        [
            "concurrentModification".into(),
            "writeOutcomeUnknown".into()
        ]
        .into()
    );
    assert!(!retry.throttling);
    let contract = crucible_ir::snapshot::write_contract(&service, "test");
    let roundtrip = crucible_ir::snapshot::read(&contract).unwrap();
    let Some(Shape::Structure(conflict)) =
        roundtrip.shape(&ShapeId::new("example.retryable_reasons", "Conflict"))
    else {
        panic!("expected conflict in the packaged contract");
    };
    let info = conflict.error.as_ref().unwrap();
    assert_eq!(info.reason_member.as_deref(), Some("reason"));
    assert_eq!(info.retryable_reasons.as_ref(), Some(retry));
    let diagnostics = service
        .require_capabilities(&crucible_ir::Capabilities::default())
        .unwrap_err();
    assert!(
        diagnostics
            .to_string()
            .contains("unsupported target capability retryable-reasons")
    );
}

#[test]
fn throttling_and_public_projection_keep_selective_rules() {
    let service = crucible_lang::load_service(&fixture("retryable-reasons")).unwrap();
    let contract = crucible_ir::snapshot::write_contract(&service, "test");
    let restored = crucible_ir::snapshot::read(&contract).unwrap();
    let projected = crucible_ir::project(&service, crucible_ir::Audience::External).unwrap();
    let error = |service: &crucible_ir::ir::Service, name| {
        let Some(Shape::Structure(shape)) =
            service.shape(&ShapeId::new("example.retryable_reasons", name))
        else {
            panic!("expected error");
        };
        shape.error.clone().unwrap()
    };
    for service in [&service, &restored, &projected] {
        let rule = error(service, "RateLimited").retryable_reasons.unwrap();
        assert!(rule.throttling);
        assert_eq!(rule.values, ["writeOutcomeUnknown".into()].into());
        assert!(error(service, "LegacyError").retryable.is_some());
    }
    let rule = error(&projected, "HiddenRetry").retryable_reasons.unwrap();
    assert!(rule.values.is_empty());
}

#[test]
fn invalid_retry_rules_are_diagnosed() {
    let error = crucible_lang::load_service(&fixture("retryable-reasons-invalid")).unwrap_err();
    for expected in [
        "requires an `@errorReason` member",
        "must list at least one enum variant",
        "duplicate retryable reason `AGAIN`",
        "unknown retryable reason `UNKNOWN`",
        "an error is `retryable` once",
        "requires a string enum target",
    ] {
        assert!(error.contains(expected), "missing {expected}: {error}");
    }
}
