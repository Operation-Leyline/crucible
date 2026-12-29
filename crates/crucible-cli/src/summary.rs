use std::collections::BTreeMap;

use crucible_ir::ShapeId;
use crucible_ir::ir::{Service, Shape, Traits};

pub(super) fn summary(service: &Service) -> String {
    let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
    for shape in service.shapes.values() {
        let kind = match shape {
            Shape::Unit { .. } => "unit",
            Shape::Simple(_) => "simple",
            Shape::Enum(_) => "enum",
            Shape::IntEnum(_) => "intEnum",
            Shape::List(_) => "list",
            Shape::Map(_) => "map",
            Shape::Structure(_) => "structure",
            Shape::Union(_) => "union",
        };
        *kinds.entry(kind).or_default() += 1;
    }
    let kinds: Vec<String> = kinds
        .iter()
        .map(|(kind, n)| format!("{n} {kind}"))
        .collect();
    let paginated = service
        .operations
        .iter()
        .filter(|op| op.paginated.is_some())
        .count();
    let tokens = service
        .operations
        .iter()
        .filter(|op| op.idempotency_token.is_some())
        .count();

    let mut out = format!(
        "{} {}\n  {} operations ({paginated} paginated, {tokens} with idempotency tokens)\n  {} shapes: {}\n",
        service.id,
        service.version,
        service.operations.len(),
        service.shapes.len(),
        kinds.join(", "),
    );
    out.push_str(&permissions_summary(service));
    let custom = custom_traits(service);
    if !custom.is_empty() {
        out.push_str("  custom traits:\n");
        for (id, uses) in custom {
            out.push_str(&format!("    {id} ×{uses}\n"));
        }
    }
    out
}

/// The permission registry's size and how operations declare requirements;
/// every pending operation is listed with its reason (docs/permissions.md
/// §4.7). Empty for a service that says nothing about authorization.
fn permissions_summary(service: &Service) -> String {
    use crucible_ir::ir::Requirements;
    let declared = service
        .operations
        .iter()
        .filter(|op| !op.requirements.is_undeclared())
        .count();
    if service.permissions.is_empty() && declared == 0 {
        return String::new();
    }
    let count = |test: fn(&Requirements) -> bool| {
        service
            .operations
            .iter()
            .filter(|op| test(&op.requirements))
            .count()
    };
    let mut out = format!(
        "  {} permissions on {} resources; {} operations require some, {} none, {} pending\n",
        service
            .permissions
            .values()
            .map(|r| r.permissions.len())
            .sum::<usize>(),
        service.permissions.len(),
        count(|r| matches!(r, Requirements::List { .. })),
        count(|r| matches!(r, Requirements::None { .. })),
        count(|r| matches!(r, Requirements::Pending { .. })),
    );
    for op in &service.operations {
        if let Requirements::Pending { reason, .. } = &op.requirements {
            out.push_str(&format!("  pending {}: {reason}\n", op.id));
        }
    }
    out
}

/// Traits from the model's own namespaces, which only a project plugin reads.
fn custom_traits(service: &Service) -> BTreeMap<&ShapeId, usize> {
    let standard = crucible_ir::ir::is_standard_trait;
    let mut maps: Vec<&Traits> = service.operations.iter().map(|op| &op.traits).collect();
    for shape in service.shapes.values() {
        if let Shape::Structure(structure) | Shape::Union(structure) = shape {
            maps.push(&structure.traits);
            maps.extend(structure.members.iter().map(|member| &member.traits));
        }
    }
    let mut uses = BTreeMap::new();
    for id in maps
        .into_iter()
        .flat_map(Traits::keys)
        .filter(|id| !standard(id))
    {
        *uses.entry(id).or_default() += 1;
    }
    uses
}

#[cfg(test)]
mod summary_tests {
    #[test]
    fn the_summary_counts_permissions_and_lists_pending_operations() {
        let source = r#"
service Shop {
    version "1"
    protocol json
    auth bearer
    operations [Ping]
    resources [Store]
}
readonly operation Ping {
    http GET "/ping"
    requires none
}
string StoreId { pattern "^s_" }
resource Store {
    id storeId: StoreId
    permission read = "store:read"
    @permissionOnly
    permission audit = "store:audit"
}
readonly operation GetStore on Store {
    http GET "/stores/{storeId}"
    requires read
    input { $storeId }
}
operation Restore on Store {
    http POST "/stores/{storeId}/restore"
    requires pending because "the handler checks"
    input { $storeId }
}
"#;
        let mut package = crucible_lang::Package::new(
            "example.shop",
            vec![crucible_lang::SourceFile {
                path: "shop.cru".into(),
                text: source.into(),
            }],
        );
        package.imports = vec!["crucible.errors".to_owned()];
        let compiled = crucible_lang::compile(&package, None);
        let service = compiled
            .service
            .clone()
            .unwrap_or_else(|| panic!("{}", compiled.render()));
        let summary = super::summary(&service);
        assert!(
            summary.contains(
                "  2 permissions on 1 resources; 1 operations require some, 1 none, 1 pending\n  pending example.shop#Restore: the handler checks\n"
            ),
            "{summary}"
        );
        let weather = crucible_lang::load_service(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/models/weather"),
        )
        .unwrap();
        assert!(!super::summary(&weather).contains("permissions"));
    }

    #[test]
    fn custom_trait_counts_use_the_multiplication_sign() {
        let service = crucible_lang::load_service(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/models/weather"),
        )
        .unwrap();
        let report = super::summary(&service);
        assert!(report.contains(" \u{00d7}"), "{report}");
    }
}
