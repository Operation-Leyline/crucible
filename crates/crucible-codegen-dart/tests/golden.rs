use crucible_codegen_dart::{Options, emit};

#[path = "../../../tests/conformance/permission_fixture.rs"]
mod permission_fixture;
#[path = "../../../tests/conformance/permissions.rs"]
mod permissions;

#[test]
fn permissions_match_goldens() {
    permissions::assert_goldens(|service| {
        emit(service, &permission_options())
            .unwrap()
            .into_iter()
            .map(|file| (file.path, file.contents))
    });
}

fn permissions_service() -> crucible_ir::ir::Service {
    let service = permission_fixture::leyline_with(std::convert::identity);
    crucible_ir::project(&service, crucible_ir::Audience::External).unwrap()
}

#[path = "../../../tests/conformance/permission_collision.rs"]
mod permission_collision;
use permission_collision::permissions_with;

fn permission_options() -> Options {
    Options {
        metadata: Default::default(),
        package_name: "leyline".into(),
        package_version: "0.0.0-dev".into(),
        endpoint: None,
    }
}

#[test]
fn permission_constants_that_dart_spells_alike_are_diagnosed() {
    let constant = emit(&permissions_with("READ"), &permission_options())
        .err()
        .unwrap();
    assert!(
        constant
            .to_string()
            .contains("spells the Dart constant `read`"),
        "{constant}"
    );
}

/// The role registry (docs/roles.md §7 "Clients") from
/// `tests/models/roles-granted-by`: the `roles.dart` library, open `Role`
/// and `Scope` classes and `roles` in catalogue order, public roles, scopes
/// and permissions only, whatever the audience; checked in as
/// `tests/golden/roles/lib/roles.dart`.
#[test]
fn role_registry_matches_golden() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/models/roles-granted-by");
    let service = crucible_lang::load_service(&dir).unwrap();
    let options = |package: &str| Options {
        metadata: Default::default(),
        package_name: package.into(),
        package_version: "0.0.0-dev".into(),
        endpoint: None,
    };
    let roles = |audience| {
        let projected = crucible_ir::project(&service, audience).unwrap();
        let files = emit(&projected, &options("notes")).unwrap();
        assert!(
            files.iter().any(|f| f.path == "lib/src/runtime/roles.dart"),
            "the registry's record types are bundled"
        );
        files
            .into_iter()
            .find(|f| f.path == "lib/roles.dart")
            .expect("a roles library")
            .contents
    };
    let external = roles(crucible_ir::Audience::External);
    assert_eq!(roles(crucible_ir::Audience::Internal), external);
    for hidden in ["auditor", "backOffice", "note:purge", "workspace:audit"] {
        assert!(!external.contains(hidden), "{hidden}");
    }
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/roles/lib/roles.dart");
    if std::env::var_os("CRUCIBLE_BLESS").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &external).unwrap();
    }
    assert_eq!(
        std::fs::read_to_string(&path)
            .unwrap_or_default()
            .replace("\r\n", "\n"),
        external,
        "rerun with CRUCIBLE_BLESS=1 and read the diff"
    );
    // A package named for the library is refused.
    let clash = emit(&service, &options("roles")).err().unwrap();
    assert!(
        clash.to_string().contains("where the roles library goes"),
        "{clash}"
    );
    // A model without roles gets neither file.
    let files = emit(&permissions_service(), &permission_options()).unwrap();
    assert!(!files.iter().any(|f| f.path.ends_with("roles.dart")));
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
    let files = emit(&service, &permission_options()).unwrap();
    let expected = r#"static const mailSend = GraphPermission("graph:mail-send");"#;
    assert!(
        files.iter().any(|file| file.contents.contains(expected)),
        "no file spells `mail-send` as {expected}"
    );
}

#[test]
fn response_stream_client_matches_golden() {
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/models/server-stream");
    let compiled = crucible_lang::compile(&crucible_lang::load_package(&dir).unwrap(), None);
    let service = compiled
        .service
        .clone()
        .unwrap_or_else(|| panic!("{}", compiled.render()));
    let files = emit(
        &service,
        &Options {
            metadata: Default::default(),
            package_name: "streams_client".into(),
            package_version: "0.0.0-dev".into(),
            endpoint: Some("https://streams.example".into()),
        },
    )
    .unwrap();
    let client_path = "lib/src/client.dart";
    let client = files.iter().find(|file| file.path == client_path).unwrap();
    assert!(client.contents.contains("ResponseStream<"));
    let golden =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/stream-client.txt");
    if std::env::var_os("CRUCIBLE_BLESS").is_some() {
        std::fs::write(&golden, &client.contents).unwrap();
    }
    assert_eq!(
        std::fs::read_to_string(golden)
            .unwrap_or_default()
            .replace("\r\n", "\n"),
        client.contents
    );
}

#[test]
fn streaming_guide_is_emitted_without_modeled_errors() {
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/models/server-stream");
    let compiled = crucible_lang::compile(&crucible_lang::load_package(&dir).unwrap(), None);
    let mut service = compiled
        .service
        .clone()
        .unwrap_or_else(|| panic!("{}", compiled.render()));
    for operation in &mut service.operations {
        operation.errors.clear();
    }
    let opts = Options {
        metadata: Default::default(),
        package_name: "streams_client".into(),
        package_version: "0.0.0-dev".into(),
        endpoint: Some("https://streams.example".into()),
    };
    let files = emit(&service, &opts).unwrap();
    let readme = &files
        .iter()
        .find(|file| file.path == "README.md")
        .unwrap()
        .contents;
    let agents = &files
        .iter()
        .find(|file| file.path == "AGENTS.md")
        .unwrap()
        .contents;
    assert!(readme.contains("## Response streams"), "{readme}");
    assert!(
        readme.contains("Streaming calls open a single-consumer ResponseStream."),
        "{readme}"
    );
    assert!(agents.contains("- Response streams:"), "{agents}");
    assert!(
        agents.contains("Streaming calls open a single-consumer ResponseStream."),
        "{agents}"
    );
    let doc = crucible_codegen_dart::guide_document(&service, &opts);
    assert!(
        doc.sections.iter().any(|section| section.id == "streaming"
            && section
                .markdown
                .contains("Streaming calls open a single-consumer ResponseStream.")),
        "{:?}",
        doc.sections
    );

    // With modelled errors present, the streaming text stays in its own
    // Response streams section rather than being appended to Errors.
    let with_errors = compiled.service.as_ref().unwrap();
    let doc_with_errors = crucible_codegen_dart::guide_document(with_errors, &opts);
    assert!(
        doc_with_errors
            .sections
            .iter()
            .any(|section| section.id == "streaming"
                && section
                    .markdown
                    .contains("Streaming calls open a single-consumer ResponseStream.")),
        "{:?}",
        doc_with_errors.sections
    );
    let errors_section = doc_with_errors
        .sections
        .iter()
        .find(|section| section.id == "errors")
        .expect("errors section");
    assert!(
        !errors_section.markdown.contains("ResponseStream"),
        "{}",
        errors_section.markdown
    );
}
