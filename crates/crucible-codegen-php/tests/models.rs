use crucible_codegen_php::{Options, emit};
use std::{fs, path::Path};

/// A package under `tests/models`, lowered.
fn load(name: &str) -> crucible_ir::ir::Service {
    compile_with(name, |text| text)
        .unwrap_or_else(|rendered| panic!("{name} compiles:\n{rendered}"))
}

/// A package under `tests/models` with every source file rewritten first;
/// the rendered diagnostics when it does not compile.
fn compile_with(
    name: &str,
    edit: impl Fn(String) -> String,
) -> Result<crucible_ir::ir::Service, String> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/models")
        .join(name);
    let mut package = crucible_lang::load_package(&dir).unwrap();
    for file in &mut package.files {
        file.text = edit(std::mem::take(&mut file.text).replace("\r\n", "\n"));
    }
    let compiled = crucible_lang::compile(&package, None);
    compiled.service.clone().ok_or_else(|| compiled.render())
}

/// The weather package with its sources rewritten first.
fn weather_with(edit: impl Fn(String) -> String) -> crucible_ir::ir::Service {
    compile_with("weather", edit).unwrap_or_else(|rendered| panic!("weather compiles:\n{rendered}"))
}

fn weather() -> crucible_ir::ir::Service {
    load("weather")
}

#[test]
fn streams_generate_a_native_iterator() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/consumers/rust-stream-client/model");
    let service = crucible_lang::load_versioned_service(&dir).unwrap();
    let files = emit(&service, &options()).expect("streaming is supported");
    let client = files
        .iter()
        .find(|file| file.path == "src/StreamsClient.php")
        .unwrap();
    assert!(
        files
            .iter()
            .any(|file| file.path == "src/Runtime/ResponseStream.php")
    );
    let snapshot = client
        .contents
        .lines()
        .map(str::trim)
        .filter(|line| {
            [
                "public function publish(",
                "public function watch(",
                "->runtime->stream(",
                "Runtime\\ResponseStream<",
            ]
            .into_iter()
            .any(|pattern| line.contains(pattern))
        })
        .map(|line| format!("{line}\n"))
        .collect::<String>();
    let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/stream-client.txt");
    if std::env::var_os("CRUCIBLE_BLESS").is_some() {
        fs::write(&golden, &snapshot).unwrap();
    }
    assert_eq!(
        snapshot,
        fs::read_to_string(golden).expect("stream client golden")
    );
    assert!(
        client
            .contents
            .contains("@throws Runtime\\StreamProtocolError")
    );
    let mut no_modeled_errors = service.clone();
    for operation in &mut no_modeled_errors.operations {
        operation.errors.clear();
    }
    let files = emit(&no_modeled_errors, &options()).unwrap();
    for path in ["README.md", "AGENTS.md"] {
        let guide = files.iter().find(|file| file.path == path).unwrap();
        assert!(
            guide
                .contents
                .contains("Example\\Weather\\Runtime\\StreamProtocolError")
        );
    }
    let surface = crucible_codegen_php::surface(&service, &options());
    let watch = surface
        .operations
        .values()
        .find(|op| op.method == "watch")
        .unwrap();
    let output = watch.output.as_ref().unwrap();
    assert_eq!(
        output.type_name,
        "\\Example\\Weather\\Runtime\\ResponseStream<\\Example\\Weather\\Progress>"
    );
    assert_eq!(output.style, "iterator");
    assert!(output.members.is_empty());
}

#[test]
fn streaming_refuses_modeled_accept_encoding() {
    let service = load("stream-accept-encoding");
    let diagnostics = emit(&service, &options())
        .err()
        .expect("a conflicting streaming header is diagnosed")
        .to_string();
    assert!(diagnostics.contains("cannot bind input member `encoding` to Accept-Encoding"));
}

#[test]
fn weather_models_generate() {
    let service = weather();
    let options = Options {
        metadata: Default::default(),
        package_name: "example/weather-client".into(),
        namespace: "Example\\Weather".into(),
        package_version: "0.0.0".into(),
        endpoint: None,
    };
    let files = emit(&service, &options).unwrap();
    let again = emit(&service, &options).unwrap();
    let transport = files
        .iter()
        .find(|file| file.path == "src/Runtime/CurlTransport.php")
        .unwrap();
    assert!(transport.contents.contains("implements HttpTransport"));
    assert!(!transport.contents.contains("openStream"));
    let snapshot = files
        .iter()
        .filter(|f| !f.path.starts_with("src/Runtime/"))
        .map(|f| format!("=== {} ===\n{}\n", f.path, f.contents))
        .collect::<String>();
    let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/package.txt");
    if std::env::var_os("CRUCIBLE_BLESS").is_some() {
        fs::create_dir_all(golden.parent().unwrap()).unwrap();
        fs::write(&golden, &snapshot).unwrap();
    }
    assert_eq!(snapshot, fs::read_to_string(golden).expect("golden"));
    assert_eq!(
        files
            .iter()
            .map(|f| (&f.path, &f.contents))
            .collect::<Vec<_>>(),
        again
            .iter()
            .map(|f| (&f.path, &f.contents))
            .collect::<Vec<_>>()
    );
    if let Some(output) = std::env::var_os("PHP_TEST_OUTPUT") {
        for file in files {
            let path = Path::new(&output).join(&file.path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, file.contents).unwrap();
        }
    }
}

fn options() -> Options {
    Options {
        metadata: Default::default(),
        package_name: "example/weather-client".into(),
        namespace: "Example\\Weather".into(),
        package_version: "0.0.0".into(),
        endpoint: None,
    }
}
#[test]
fn configuration_and_reserved_names_are_diagnosed() {
    let service = weather();
    for name in [
        "../escape",
        "Example/client",
        "example/",
        "example/../client",
    ] {
        let mut config = options();
        config.package_name = name.into();
        assert!(emit(&service, &config).is_err(), "{name}");
    }
    for namespace in ["", "Example\\class", "Example\\__PROPERTY__", "../escape"] {
        let mut config = options();
        config.namespace = namespace.into();
        assert!(emit(&service, &config).is_err(), "{namespace}");
    }
    for name in [
        "__PROPERTY__",
        "String",
        "Decoder",
        "WeatherClient",
        "Schema",
        "Runtime",
    ] {
        let service = weather_with(|text| text.replace("CitySummary", name));
        assert!(emit(&service, &options()).is_err(), "{name}");
    }
}
#[test]
fn model_field_and_union_collisions_are_collected() {
    let service = weather_with(|text| {
        text.replace(
            "        clientToken?: string\n",
            "        clientToken?: string\n        message?: string\n        messageValue?: string\n",
        )
        .replace(
            "    unknown\n}",
            "    unknown\n    unknownVariant: string\n}",
        )
    });
    assert_eq!(emit(&service, &options()).err().unwrap().len(), 2);
}
#[test]
fn recursive_aliases_are_diagnosed_before_doc_type_expansion() {
    let rendered = compile_with("weather", |text| {
        text.replace(
            "list CitySummaries: CitySummary",
            "list CitySummaries: CitySummaries",
        )
    })
    .expect_err("a list of itself is refused");
    assert!(rendered.contains("recursive"), "{rendered}");
}
#[test]
fn reserved_enum_constants_are_escaped_with_collision_checks() {
    let sky = |extra: &'static str| {
        weather_with(move |text| text.replace("enum Sky {\n", &format!("enum Sky {{\n{extra}")))
    };
    let files = emit(&sky("    DEFAULT = \"default\"\n"), &options()).unwrap();
    assert!(
        files
            .iter()
            .find(|f| f.path.ends_with("Sky.php"))
            .unwrap()
            .contents
            .contains("const DEFAULT_VALUE = 'default'")
    );
    let both = sky("    DEFAULT = \"default\"\n    DEFAULT_VALUE = \"different\"\n");
    assert!(emit(&both, &options()).is_err());
}
fn vault() -> (crucible_ir::ir::Service, Options) {
    let service = load("client-docs-vault");
    let options = Options {
        metadata: Default::default(),
        package_name: "example/vault".into(),
        namespace: "VaultSdk".into(),
        package_version: "0.0.0".into(),
        endpoint: None,
    };
    (service, options)
}

fn vault_files() -> Vec<crucible_codegen_php::File> {
    let (service, options) = vault();
    emit(&service, &options).unwrap()
}

#[test]
fn model_documentation_reaches_models_and_client() {
    let files = vault_files();
    let file = |path: &str| {
        &files
            .iter()
            .find(|f| f.path == path)
            .unwrap_or_else(|| panic!("{path}"))
            .contents
    };
    let secret = file("src/Secret.php");
    let client = file("src/VaultClient.php");
    for (text, source) in [
        (" * A stored secret.", secret),
        (
            " * @param string $name The <b>name</b> of the secret.",
            secret,
        ),
        (" * What a secret unlocks.", file("src/Kind.php")),
        (" * A website login.", file("src/Kind.php")),
        (" * Rarely rotated.", file("src/Level.php")),
        (" * A way to prove identity.", file("src/Credential.php")),
        (" * A password.", file("src/CredentialPassword.php")),
        (
            " * The caller may not read this secret.",
            file("src/AccessDenied.php"),
        ),
        (" * Reads one secret.", client),
        (" * Stores secrets.", client),
        (r" * @throws \VaultSdk\AccessDenied", client),
        (" * Read-only: retried automatically", client),
        (" * Idempotent: retried automatically", client),
        ("`clientToken` is filled with a fresh token", client),
        (" * Every page of `listSecrets()`", client),
    ] {
        assert!(source.contains(text), "{text}");
    }
    // `*/` in model text cannot end the docblock and `@since` cannot start
    // a tag; the doc link `[Secret]` is a `{@see}` tag.
    assert!(client.contains(r"`*\/`"));
    assert!(client.contains(r"and {@see \VaultSdk\Secret} for"));
    assert!(!client.contains("`*/`"));
}

#[test]
fn sensitive_members_are_redacted_in_string_representations() {
    let files = vault_files();
    let source = |path: &str| {
        &files
            .iter()
            .find(|f| f.path == path)
            .unwrap_or_else(|| panic!("{path}"))
            .contents
    };
    let secret = source("src/Secret.php");
    for member in ["password", "pin", "history", "byName"] {
        assert!(
            secret.contains(&format!(
                r"'{member}' => \VaultSdk\Runtime\Describe::redact($this->{member})"
            )),
            "{member}"
        );
    }
    for member in ["name", "aliases", "labels", "kind", "revision"] {
        assert!(
            !secret.contains(&format!(
                r"'{member}' => \VaultSdk\Runtime\Describe::redact"
            )),
            "{member}"
        );
    }
    assert!(secret.contains(r"'payload' => \VaultSdk\Runtime\Describe::bytes($this->payload)"));
    assert!(
        source("src/AccessDenied.php")
            .contains(r"'reason' => \VaultSdk\Runtime\Describe::redact($this->reason)")
    );
    assert!(source("src/CredentialPassword.php").contains("Describe::redact($this->value)"));
    assert!(source("src/CredentialPin.php").contains("Describe::redact($this->value)"));
    assert!(!source("src/CredentialUsername.php").contains("Describe::redact"));
    assert!(
        source("src/CredentialUnknownVariant.php").contains("['unknownVariant' => $this->name]")
    );
}

#[test]
fn vault_package_matches_golden() {
    let snapshot = vault_files()
        .iter()
        .filter(|f| !f.path.starts_with("src/Runtime/") && f.path.ends_with(".php"))
        .map(|f| format!("=== {} ===\n{}\n", f.path, f.contents))
        .collect::<String>();
    let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/vault.txt");
    if std::env::var_os("CRUCIBLE_BLESS").is_some() {
        fs::write(&golden, &snapshot).unwrap();
    }
    assert_eq!(
        snapshot.replace("\r\n", "\n"),
        fs::read_to_string(golden)
            .expect("golden")
            .replace("\r\n", "\n")
    );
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

/// The permissions fixture as a client sees it.
fn permissions_service() -> crucible_ir::ir::Service {
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/permissions");
    let compiled = crucible_lang::compile(&crucible_lang::load_package(&dir).unwrap(), None);
    let rendered = compiled.render();
    let full = compiled
        .service
        .unwrap_or_else(|| panic!("the fixture compiles:\n{rendered}"));
    crucible_ir::project(&full, crucible_ir::Audience::External).unwrap()
}

/// `READ` names the same constant as `read`: one resource's permissions
/// must stay distinct after the language's naming, or one would vanish.
#[test]
fn permission_constant_collisions_are_diagnosed() {
    let mut service = permissions_service();
    let graph = service
        .permissions
        .values_mut()
        .find(|resource| resource.name == "graph")
        .unwrap();
    let mut twin = graph.permissions[0].clone();
    assert_eq!(twin.symbol, "read");
    twin.symbol = "READ".into();
    twin.value = "graph:read-again".into();
    graph.permissions.push(twin);
    let errors = emit(&service, &options()).err().expect("a collision fails");
    assert!(
        errors.to_string().contains("`READ` of `Graph` shares"),
        "{errors}"
    );
}

/// The role registry (docs/roles.md §7 "Clients") from
/// `tests/models/roles-granted-by`: the `Roles` namespace (`Role`,
/// `Scope` and the `ROLES` registry Composer loads), checked in under
/// `tests/golden/roles/`, with public roles, scopes and permissions only
/// whatever the audience; and nothing of it for a model without roles.
#[test]
fn role_registry_matches_golden() {
    let service = load("roles-granted-by");
    let generated = |audience| {
        let projected = crucible_ir::project(&service, audience).unwrap();
        emit(&projected, &options()).unwrap()
    };
    let roles = |files: &[crucible_codegen_php::File]| -> Vec<(String, String)> {
        files
            .iter()
            .filter(|f| f.path.starts_with("src/Roles/"))
            .map(|f| (f.path.clone(), f.contents.clone()))
            .collect()
    };
    let files = generated(crucible_ir::Audience::External);
    let external = roles(&files);
    assert_eq!(roles(&generated(crucible_ir::Audience::Internal)), external);
    let paths: Vec<&str> = external.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(
        paths,
        [
            "src/Roles/Role.php",
            "src/Roles/Scope.php",
            "src/Roles/registry.php"
        ]
    );
    let manifest: serde_json::Value = serde_json::from_str(
        &files
            .iter()
            .find(|f| f.path == "composer.json")
            .unwrap()
            .contents,
    )
    .unwrap();
    assert_eq!(
        manifest["autoload"]["files"],
        serde_json::json!(["src/Permissions/registry.php", "src/Roles/registry.php"])
    );
    for path in [
        "src/Runtime/RoleDescription.php",
        "src/Runtime/RolePermission.php",
    ] {
        assert!(files.iter().any(|f| f.path == path), "{path}");
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/roles");
    for (path, contents) in &external {
        for hidden in ["auditor", "backOffice", "note:purge", "workspace:audit"] {
            assert!(!contents.contains(hidden), "{path}: {hidden}");
        }
        let golden = root.join(path.strip_prefix("src/Roles/").unwrap());
        if std::env::var_os("CRUCIBLE_BLESS").is_some() {
            std::fs::create_dir_all(golden.parent().unwrap()).unwrap();
            std::fs::write(&golden, contents).unwrap();
        }
        assert_eq!(
            std::fs::read_to_string(&golden)
                .unwrap_or_default()
                .replace("\r\n", "\n"),
            *contents,
            "{path}; rerun with CRUCIBLE_BLESS=1 and read the diff"
        );
    }
    for service in [weather(), permissions_service()] {
        let files = emit(&service, &options()).unwrap();
        assert!(!files.iter().any(|f| f.path.contains("Role")));
    }
}

/// No `Permissions` namespace without permissions; with them, a class per
/// resource, the registry file Composer loads and the record types.
#[test]
fn permissions_ship_only_with_permissions() {
    let manifest = |files: &[crucible_codegen_php::File]| -> serde_json::Value {
        let file = files.iter().find(|f| f.path == "composer.json").unwrap();
        serde_json::from_str(&file.contents).unwrap()
    };
    let files = emit(&weather(), &options()).unwrap();
    assert!(!files.iter().any(|f| f.path.contains("Permission")));
    assert!(manifest(&files)["autoload"].get("files").is_none());
    let files = emit(&permissions_service(), &options()).unwrap();
    assert_eq!(
        manifest(&files)["autoload"]["files"],
        serde_json::json!(["src/Permissions/registry.php"])
    );
    for path in [
        "src/Permissions/GraphPermission.php",
        "src/Permissions/HistoryPermission.php",
        "src/Permissions/OrganizationPermission.php",
        "src/Permissions/registry.php",
        "src/Runtime/PermissionDescription.php",
        "src/Runtime/ResourcePermissions.php",
    ] {
        assert!(files.iter().any(|f| f.path == path), "{path}");
    }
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
    let expected = r#"public const MAIL_SEND = 'graph:mail-send';"#;
    assert!(
        files.iter().any(|file| file.contents.contains(expected)),
        "no file spells `mail-send` as {expected}"
    );
}

#[test]
fn configured_error_documentation_preserves_unconfigured_runtime() {
    let files =
        emit(&load("error-docs"), &options()).expect("configured error documentation is supported");
    let metadata = files
        .iter()
        .find(|file| file.path.ends_with("ErrorMetadata.php"))
        .unwrap();
    assert!(metadata.contents.contains("docUrl"));
    let ordinary = emit(&weather(), &options()).unwrap();
    let metadata = ordinary
        .iter()
        .find(|file| file.path.ends_with("ErrorMetadata.php"))
        .unwrap();
    assert!(!metadata.contents.contains("docUrl"));
}
