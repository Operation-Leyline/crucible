use crucible_codegen_r::{Options, emit};

fn options() -> Options {
    Options {
        metadata: Default::default(),
        package_name: "leyline.client".into(),
        package_version: "0.0.0".into(),
        endpoint: None,
    }
}

/// The typed permissions fixture (`tests/fixtures/permissions`) as a client
/// sees it (docs/permissions.md §6.3), hostile documentation included: every
/// generated file that names a permission, checked in under
/// `tests/golden/permissions/`. No file names an internal permission, and a
/// checked-in file no generated one matches any more is reported as stale
/// (blessing removes it).
#[test]
fn permissions_match_goldens() {
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/permissions");
    let compiled = crucible_lang::compile(&crucible_lang::load_package(&dir).unwrap(), None);
    let rendered = compiled.render();
    let full = compiled
        .service
        .unwrap_or_else(|| panic!("the fixture compiles:\n{rendered}"));
    // Every internal value, an alias of an internal permission's included.
    let internal: Vec<String> = full
        .permissions
        .values()
        .flat_map(|resource| {
            resource.permissions.iter().filter_map(move |p| {
                let primary = p
                    .alias_of
                    .as_deref()
                    .and_then(|symbol| resource.permission(symbol))
                    .unwrap_or(p);
                (primary.tier == crucible_ir::ir::Tier::Internal).then(|| p.value.clone())
            })
        })
        .collect();
    assert!(
        !internal.is_empty(),
        "the fixture declares internal permissions"
    );
    let service = crucible_ir::project(&full, crucible_ir::Audience::External).unwrap();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/permissions");
    let bless = std::env::var_os("CRUCIBLE_BLESS").is_some();
    let mut expected = std::collections::BTreeSet::new();
    for file in emit(&service, &options()).unwrap() {
        for value in &internal {
            assert!(
                !file.contents.contains(value.as_str()),
                "{} names {value}",
                file.path
            );
        }
        if !file.contents.contains("graph:read") {
            continue;
        }
        expected.insert(file.path.clone());
        let path = root.join(&file.path);
        if bless {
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
    assert!(!expected.is_empty(), "no generated file names a permission");
    fn checked_in(dir: &std::path::Path, prefix: &str, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
            if entry.path().is_dir() {
                checked_in(&entry.path(), &format!("{name}/"), out);
            } else {
                out.push(name);
            }
        }
    }
    let mut files = Vec::new();
    checked_in(&root, "", &mut files);
    let stale: Vec<String> = files
        .into_iter()
        .filter(|path| !expected.contains(path))
        .collect();
    if bless {
        for path in &stale {
            std::fs::remove_file(root.join(path)).unwrap();
        }
    } else {
        assert!(
            stale.is_empty(),
            "stale permission goldens {stale:?}; rerun with CRUCIBLE_BLESS=1"
        );
    }
}

/// The typed permissions fixture as a client sees it; `edit` rewrites its
/// `.cru` source first.
fn leyline_with(edit: impl Fn(String) -> String) -> crucible_ir::ir::Service {
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/permissions");
    let mut package = crucible_lang::load_package(&dir).unwrap();
    for file in &mut package.files {
        file.text = edit(std::mem::take(&mut file.text));
    }
    let compiled = crucible_lang::compile(&package, None);
    let rendered = compiled.render();
    let service = compiled
        .service
        .unwrap_or_else(|| panic!("the fixture compiles:\n{rendered}"));
    crucible_ir::project(&service, crucible_ir::Audience::External).unwrap()
}

/// The messages of the diagnostics `emit` reports for `service`.
fn diagnostics(service: &crucible_ir::ir::Service) -> Vec<String> {
    match emit(service, &options()) {
        Ok(_) => Vec::new(),
        Err(diagnostics) => diagnostics.iter().map(|d| d.message.clone()).collect(),
    }
}

/// A permission export a model already names, and two permissions of one
/// resource with one R name, are diagnostics: never a rename.
#[test]
fn colliding_permission_names_are_diagnostics() {
    let service = leyline_with(|text| text.replace("permission audit =", "permission READ ="));
    let messages = diagnostics(&service);
    assert!(
        messages.contains(
            &"permission `READ` of `Graph` shares the R name `GraphPermission$read` with another"
                .to_owned()
        ),
        "{messages:?}"
    );
    let service = leyline_with(|text| text.replace("HistoryRef", "GraphPermission"));
    let messages = diagnostics(&service);
    assert!(
        messages.contains(
            &"the R permission export `GraphPermission` collides with a model or runtime export"
                .to_owned()
        ),
        "{messages:?}"
    );
}

/// The role registry (docs/roles.md §7 "Clients") from
/// `tests/models/roles-granted-by`: `NotesRole`, `NotesScope` and `ROLES`
/// in catalogue order, public roles, scopes and permissions only, whatever
/// the audience; checked in under `tests/golden/roles/`, and exported.
#[test]
fn roles_match_goldens() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/models/roles-granted-by");
    let full = crucible_lang::load_service(&dir).unwrap();
    let notes = Options {
        package_name: "notes.client".into(),
        ..options()
    };
    let generated = |audience| {
        let service = crucible_ir::project(&full, audience).unwrap();
        emit(&service, &notes).unwrap()
    };
    let roles = |files: &[crucible_codegen_r::File]| {
        files
            .iter()
            .filter(|file| file.path.contains("roles."))
            .map(|file| (file.path.clone(), file.contents.clone()))
            .collect::<Vec<_>>()
    };
    let external = generated(crucible_ir::Audience::External);
    let files = roles(&external);
    assert_eq!(roles(&generated(crucible_ir::Audience::Internal)), files);
    assert_eq!(
        files
            .iter()
            .map(|(path, _)| path.as_str())
            .collect::<Vec<_>>(),
        ["R/roles.R", "man/roles.Rd"]
    );
    let namespace = &external
        .iter()
        .find(|file| file.path == "NAMESPACE")
        .unwrap()
        .contents;
    for name in ["ROLES", "NotesRole", "NotesScope"] {
        assert!(
            namespace.contains(&format!("export(\"{name}\")")),
            "{namespace}"
        );
    }
    let client_rd = &external
        .iter()
        .find(|file| file.path == "man/client.Rd")
        .unwrap()
        .contents;
    let roles_rd = &external
        .iter()
        .find(|file| file.path == "man/roles.Rd")
        .unwrap()
        .contents;
    for name in ["ROLES", "NotesRole", "NotesScope"] {
        let alias = format!("\\alias{{{name}}}\n");
        assert!(roles_rd.contains(&alias), "{roles_rd}");
        assert!(
            !client_rd.contains(&alias),
            "man/client.Rd repeats role alias {name}:\n{client_rd}"
        );
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/roles");
    for (path, contents) in &files {
        for hidden in ["auditor", "backOffice", "note:purge", "workspace:audit"] {
            assert!(!contents.contains(hidden), "{path} names {hidden}");
        }
        let golden = root.join(path);
        if std::env::var_os("CRUCIBLE_BLESS").is_some() {
            std::fs::create_dir_all(golden.parent().unwrap()).unwrap();
            std::fs::write(&golden, contents).unwrap();
        }
        assert_eq!(
            &std::fs::read_to_string(&golden)
                .unwrap_or_default()
                .replace("\r\n", "\n"),
            contents,
            "{path}; rerun with CRUCIBLE_BLESS=1 and read the diff"
        );
    }
    // A model without roles gets no role files or exports.
    let weather = crucible_lang::load_service(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/models/weather"),
    )
    .unwrap();
    let files = emit(&weather, &options()).unwrap();
    assert!(files.iter().all(|file| !file.path.contains("roles.")));
    let namespace = &files
        .iter()
        .find(|file| file.path == "NAMESPACE")
        .unwrap()
        .contents;
    assert!(!namespace.contains("ROLES"), "{namespace}");
}

/// A model without permissions gets no permission files or exports.
#[test]
fn a_model_without_permissions_has_no_permission_files() {
    let weather = crucible_lang::load_service(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/models/weather"),
    )
    .unwrap();
    let files = emit(&weather, &options()).unwrap();
    assert!(files.iter().all(|file| !file.path.contains("permissions")));
    let namespace = &files
        .iter()
        .find(|file| file.path == "NAMESPACE")
        .unwrap()
        .contents;
    assert!(!namespace.contains("PERMISSIONS"), "{namespace}");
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
    let expected = r#"`mail_send` = "graph:mail-send""#;
    assert!(
        files.iter().any(|file| file.contents.contains(expected)),
        "no file spells `mail-send` as {expected}"
    );
}
