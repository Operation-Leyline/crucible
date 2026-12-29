use crucible_codegen_c::{Options, emit};

fn options() -> Options {
    Options {
        metadata: Default::default(),
        package_name: "leyline_client".into(),
        prefix: "leyline".into(),
        package_version: "0.0.0".into(),
        endpoint: None,
    }
}

#[path = "../../../tests/conformance/permission_fixture.rs"]
mod permission_fixture;
#[path = "../../../tests/conformance/permissions.rs"]
mod permissions;

#[test]
fn permissions_match_goldens() {
    permissions::assert_goldens(|service| {
        emit(service, &options())
            .unwrap()
            .into_iter()
            .map(|file| (file.path, file.contents))
    });
}

fn leyline_with(edit: impl Fn(String) -> String) -> crucible_ir::ir::Service {
    let service = permission_fixture::leyline_with(edit);
    crucible_ir::project(&service, crucible_ir::Audience::External).unwrap()
}

/// The messages of the diagnostics `emit` reports for `service`.
fn diagnostics(service: &crucible_ir::ir::Service) -> Vec<String> {
    match emit(service, &options()) {
        Ok(_) => Vec::new(),
        Err(diagnostics) => diagnostics.iter().map(|d| d.message.clone()).collect(),
    }
}

/// Two permissions of one resource with one C name, and a permission type
/// a model's symbol already names, are diagnostics: never a rename.
#[test]
fn colliding_permission_symbols_are_diagnostics() {
    let service = leyline_with(|text| text.replace("permission audit =", "permission READ ="));
    let messages = diagnostics(&service);
    assert!(
        messages.contains(&"permission `READ` of `Graph` shares the C symbol `leyline_graph_permission_known_read` with another generated symbol".to_owned()),
        "{messages:?}"
    );
    // A resource `ModelsHistory`'s type is what a model `HistoryPermission`
    // is in C's one namespace.
    let service = leyline_with(|text| {
        text.replace("History", "ModelsHistory")
            .replace("ModelsHistoryRef", "HistoryPermission")
    });
    let messages = diagnostics(&service);
    assert!(
        messages.contains(&"the permission type of `ModelsHistory` shares the C symbol `leyline_models_history_permission` with another generated symbol".to_owned()),
        "{messages:?}"
    );
}

/// The role registry (docs/roles.md §7 "Clients") from
/// `tests/models/roles-granted-by`: open role and scope types and the
/// static registry in catalogue order, public roles, scopes and permissions
/// only, whatever the audience; checked in under `tests/golden/roles/`.
#[test]
fn roles_match_goldens() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/models/roles-granted-by");
    let full = crucible_lang::load_service(&dir).unwrap();
    let notes = Options {
        package_name: "notes_client".into(),
        prefix: "notes".into(),
        ..options()
    };
    let roles = |audience| {
        let service = crucible_ir::project(&full, audience).unwrap();
        emit(&service, &notes)
            .unwrap()
            .into_iter()
            .filter(|file| file.path.contains("roles."))
            .collect::<Vec<_>>()
    };
    let external = roles(crucible_ir::Audience::External);
    let internal = roles(crucible_ir::Audience::Internal);
    assert_eq!(
        external.iter().map(|f| &f.path).collect::<Vec<_>>(),
        ["include/notes_client/roles.h", "src/roles.c"]
    );
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/roles");
    for (file, server) in external.iter().zip(&internal) {
        assert_eq!(file.contents, server.contents, "{}", file.path);
        for hidden in ["auditor", "backOffice", "note:purge", "workspace:audit"] {
            assert!(
                !file.contents.contains(hidden),
                "{} names {hidden}",
                file.path
            );
        }
        let path = root.join(&file.path);
        if std::env::var_os("CRUCIBLE_BLESS").is_some() {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, &file.contents).unwrap();
        }
        assert_eq!(
            std::fs::read_to_string(&path)
                .unwrap_or_default()
                .replace("\r\n", "\n"),
            file.contents,
            "{}; rerun with CRUCIBLE_BLESS=1 and read the diff",
            file.path
        );
    }
    // A model without roles gets no role files.
    let weather = crucible_lang::load_service(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/models/weather"),
    )
    .unwrap();
    assert!(
        emit(&weather, &options())
            .unwrap()
            .iter()
            .all(|file| !file.path.contains("roles."))
    );
}

/// A model without permissions gets no permission files.
#[test]
fn a_model_without_permissions_has_no_permission_files() {
    let weather = crucible_lang::load_service(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/models/weather"),
    )
    .unwrap();
    let files = emit(&weather, &options()).unwrap();
    assert!(files.iter().all(|file| !file.path.contains("permissions")));
}

/// A hyphen in a permission's symbol (`mail-send`, which `.cru` allows)
/// starts a word of the constant's name, since no client language allows
/// one in a name (`constant_symbol`).
#[test]
fn hyphenated_permission_symbols_spell_words() {
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/permissions");
    let compiled = crucible_lang::compile(&crucible_lang::load_package(&dir).unwrap(), None);
    let full = compiled.service.expect("the fixture compiles");
    let mut service = crucible_ir::project(&full, crucible_ir::Audience::External).unwrap();
    let graph = service
        .permissions
        .values_mut()
        .find(|resource| resource.name == "graph")
        .unwrap();
    let mut hyphenated = graph.permissions[0].clone();
    hyphenated.symbol = "mail-send".into();
    hyphenated.value = "graph:mail-send".into();
    graph.permissions.push(hyphenated);
    let files = emit(&service, &options()).unwrap();
    let expected = r#"_graph_permission_known_mail_send(void)"#;
    assert!(
        files.iter().any(|file| file.contents.contains(expected)),
        "no file spells `mail-send` as {expected}"
    );
}
