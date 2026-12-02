use crucible_codegen_kotlin::{Options, emit};
use std::{fs, path::Path};

/// A package under `tests/models`, lowered.
fn load(name: &str) -> crucible_ir::ir::Service {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/models")
        .join(name);
    crucible_lang::load_service(&dir)
        .unwrap_or_else(|rendered| panic!("{name} compiles:\n{rendered}"))
}

/// A package under `tests/models` with every source file rewritten first.
fn load_with(name: &str, edit: impl Fn(String) -> String) -> crucible_ir::ir::Service {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/models")
        .join(name);
    let mut package = crucible_lang::load_package(&dir).unwrap();
    for file in &mut package.files {
        file.text = edit(std::mem::take(&mut file.text).replace("\r\n", "\n"));
    }
    let compiled = crucible_lang::compile(&package, None);
    let rendered = compiled.render();
    compiled
        .service
        .unwrap_or_else(|| panic!("{name} compiles:\n{rendered}"))
}

fn weather() -> crucible_ir::ir::Service {
    load("weather")
}

fn options() -> Options {
    Options {
        metadata: Default::default(),
        group_id: "example".into(),
        artifact_id: "weather-client".into(),
        package_name: "example.weather".into(),
        package_version: "0.0.0-dev".into(),
        endpoint: Some("https://weather.example".into()),
    }
}

#[test]
fn client_name_follows_service_identity() {
    let mut service = weather();
    service.id = crucible_ir::ShapeId::new("dev.leyline", "Leyline");
    let files = emit(&service, &options()).unwrap();
    let client = files
        .iter()
        .find(|file| file.path.ends_with("/LeylineClient.kt"))
        .unwrap();
    assert!(
        client
            .contents
            .contains("class LeylineClient(config: ClientConfig)")
    );
    assert!(!files.iter().any(|file| file.path.ends_with("/Client.kt")));
}

#[test]
fn clearable_inputs_match_goldens() {
    let service = load("clearable-snippets");
    let files = emit(&service, &options()).unwrap();
    for name in ["ClearInput.kt", "CollisionInput.kt"] {
        let file = files.iter().find(|file| file.path.ends_with(name)).unwrap();
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/golden/clearable")
            .join(name);
        if std::env::var_os("CRUCIBLE_BLESS").is_some() {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, &file.contents).unwrap();
        }
        assert_eq!(
            fs::read_to_string(path).unwrap().replace("\r\n", "\n"),
            file.contents,
            "{name}"
        );
    }
    let surface = crucible_codegen_kotlin::surface(&service, &options());
    let snippet = &surface.operations["example.clearable#Collision"].snippet;
    assert!(snippet.contains("clearDescription()"));
    assert!(snippet.contains("clearDescription = \"keep\""));
}

#[test]
fn optional_helper_names_match_between_models_and_clearable_snippets() {
    let service = load_with("clearable-snippets", |source| {
        source
            .replace(
                "clearable description?: string\n        other?: string",
                "clearable isReady?: boolean\n        clearable IsReady?: boolean\n        isReady2?: boolean",
            )
            .replace(
                "description: null, other: \"keep\"",
                "isReady: true, IsReady: null, isReady2: true",
            )
    });
    let files = emit(&service, &options()).unwrap();
    let input = &files
        .iter()
        .find(|file| file.path.ends_with("/ClearInput.kt"))
        .unwrap()
        .contents;
    for stem in ["IsReady", "IsReady2", "IsReady3"] {
        for prefix in ["has", "unset"] {
            let helper = format!("fun {prefix}{stem}()");
            assert_eq!(input.matches(&helper).count(), 1, "{helper}");
        }
    }
    assert_eq!(input.matches("fun clearIsReady()").count(), 1);
    assert!(input.contains("fun clearIsReady3() { __crucibleField1 ="));
    assert!(!input.contains("fun clearIsReady2()"));

    let surface = crucible_codegen_kotlin::surface(&service, &options());
    let snippet = &surface.operations["example.clearable#Clear"].snippet;
    assert!(snippet.contains("isReady = true"));
    assert!(snippet.contains("isReady2 = true"));
    assert!(snippet.contains("clearIsReady3()"));
    assert!(!snippet.contains("clearIsReady()"));
}

#[test]
fn weather_matches_goldens() {
    let service = weather();
    for file in emit(&service, &options()).unwrap() {
        if file.path.ends_with(".kt")
            && !file.path.contains("/model/")
            && !["ModelCodecs.kt", "WeatherClient.kt"]
                .iter()
                .any(|name| file.path.ends_with(name))
        {
            continue;
        }
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/golden")
            .join(&file.path);
        if std::env::var_os("CRUCIBLE_BLESS").is_some() {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, &file.contents).unwrap();
        }
        assert_eq!(
            fs::read_to_string(path)
                .unwrap_or_default()
                .replace("\r\n", "\n"),
            file.contents,
            "{}",
            file.path
        );
    }
}

#[test]
fn response_stream_surface_matches_golden() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let service =
        crucible_lang::load_service(&root.join("../../tests/consumers/rust-stream-client/model"))
            .unwrap();
    let config = Options {
        package_name: "example.streams".into(),
        ..options()
    };
    let files = emit(&service, &config).unwrap();
    let client = files
        .iter()
        .find(|file| file.path.ends_with("/StreamsClient.kt"))
        .unwrap();
    let signatures: Vec<_> = client
        .contents
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("suspend fun ") && line.contains(".ResponseStream<"))
        .collect();
    let signatures = signatures.join("\n") + "\n";
    let path = root.join("tests/golden/streaming/methods.txt");
    if std::env::var_os("CRUCIBLE_BLESS").is_some() {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, &signatures).unwrap();
    }
    assert_eq!(
        fs::read_to_string(&path).unwrap().replace("\r\n", "\n"),
        signatures
    );
    assert!(
        client
            .contents
            .contains("@throws example.streams.StreamProtocolError")
    );
    assert!(
        client
            .contents
            .contains("runtime.call(\"Read\", null) as example.streams.model.`ReadOutput`")
    );
    assert!(
        files
            .iter()
            .any(|file| file.path.ends_with("/ResponseStream.kt"))
    );
    let surface = crucible_codegen_kotlin::surface(&service, &config);
    let watch = &surface.operations["example.streams#Watch"];
    let output = watch.output.as_ref().unwrap();
    assert_eq!(output.type_name, "example.streams.ResponseStream<Progress>");
    assert_eq!(output.style, "flow");
    assert!(watch.snippet.contains("events.items.collect"));
    let readme = files.iter().find(|file| file.path == "README.md").unwrap();
    assert!(readme.contents.contains("maxStreamEventBytes"));
}

#[test]
fn rejects_jvm_accessor_and_union_collisions() {
    let edit = |text: String| {
        text.replace(
            "        clientToken?: string\n",
            "        clientToken?: string\n        foo?: string\n        Foo?: string\n        isBar?: string\n        bar?: string\n",
        )
        .replace(
            "    unknown\n}",
            "    unknown\n    location: string\n    models\n}",
        )
    };
    let service = load_with("weather", edit);
    assert_eq!(emit(&service, &options()).err().unwrap().len(), 4);
    let service = load_with("weather", |text| {
        edit(text).replace("Location", "UnknownVariant")
    });
    assert_eq!(emit(&service, &options()).err().unwrap().len(), 4);
}

#[test]
fn configuration_and_get_body_are_diagnosed() {
    let mut service = weather();
    service
        .operations
        .iter_mut()
        .find(|operation| operation.id.name() == "CreateCity")
        .unwrap()
        .method = "GET".into();
    let mut config = options();
    config.package_name = "../bad".into();
    config.group_id = "<bad>".into();
    assert_eq!(emit(&service, &config).err().unwrap().len(), 3);
}

#[test]
fn escapes_kotlin_literals_without_rewriting_literal_backslashes() {
    let service = weather();
    let mut config = options();
    config.endpoint = Some("https://example/\\foo/$bar/\u{000c}/\"/\n".into());
    let files = emit(&service, &config).unwrap();
    let client = files
        .iter()
        .find(|file| file.path.ends_with("/WeatherClient.kt"))
        .unwrap();
    assert!(
        client
            .contents
            .contains(r#""https://example/\\foo/\$bar/\u000c/\"/\n""#)
    );
}

#[test]
fn runtime_policy_model_generates_and_reserves_the_quota_accessor() {
    let service = load("runtime-policy");
    let mut config = options();
    config.package_name = "example.policy".into();
    let files = emit(&service, &config).unwrap();
    let client = files
        .iter()
        .find(|file| file.path.ends_with("/RecordsClient.kt"))
        .unwrap();
    assert!(
        client
            .contents
            .contains("val retryQuota: RetryQuota? get() = runtime.retryQuota")
    );

    // The quota accessor and its JVM getter are client member names an operation cannot take.
    for name in ["RetryQuota", "GetRetryQuota"] {
        let service = load_with("runtime-policy", |text| {
            if !text.contains("service Records") {
                return text;
            }
            let operation =
                format!("\nreadonly operation {name} {{\n    http GET \"/{name}\"\n}}\n");
            text.replace("operations [", &format!("operations [{name}, ")) + &operation
        });
        assert_eq!(emit(&service, &config).err().unwrap().len(), 1, "{name}");
    }
}

fn docs_files() -> Vec<crucible_codegen_kotlin::File> {
    let service = load("client-docs-jvm");
    emit(&service, &options()).unwrap()
}

#[test]
fn model_documentation_cannot_break_out_of_kdoc() {
    for file in docs_files().iter().filter(|f| f.path.ends_with(".kt")) {
        // Kotlin comments nest, so a stray `/*` is as fatal as a stray `*/`.
        assert_eq!(
            file.contents.matches("/*").count(),
            file.contents.matches("*/").count(),
            "{} has a stray comment delimiter",
            file.path
        );
    }
    let client = docs_files()
        .into_iter()
        .find(|f| f.path.ends_with("/DocsClient.kt"))
        .unwrap()
        .contents;
    assert!(client.contains("**someone**"));
    assert!(client.contains(r"\<b\>html\</b\> \@param"));
    assert!(client.contains("@throws example.weather.model.Unavailable"));
}

#[test]
fn sensitive_members_are_redacted_in_to_string() {
    let files = docs_files();
    let source = |name: &str| {
        &files
            .iter()
            .find(|f| f.path.ends_with(name))
            .unwrap()
            .contents
    };
    let input = source("/model/GreetInput.kt");
    // Direct, via a sensitive target shape, and via a collection of one.
    for member in ["password", "token", "secrets"] {
        assert!(
            input.contains(&format!(
                "\"{member}\" to example.weather.ModelFormat.redact("
            )),
            "{member} must be redacted"
        );
    }
    assert!(input.contains("\"names\" to __crucibleField"));
    // `@sensitive` on the shape covers its untagged members.
    assert!(
        source("/model/Classified.kt")
            .contains("\"detail\" to example.weather.ModelFormat.redact(")
    );
    assert!(source("/model/Profile.kt").contains("\"pin\" to example.weather.ModelFormat.redact("));
    assert!(source("/model/Choice.kt").contains("ModelFormat.redact(value)"));
    assert!(
        source("/model/Unavailable.kt")
            .contains("\"retryToken\" to example.weather.ModelFormat.redact(")
    );
}

#[test]
fn enum_wire_values_cannot_break_out_of_kdoc() {
    let service = load_with("client-docs-jvm", |text| {
        text.replace("Fast = \"fast\"", "Fast = \"a*/ b/* c`d\"")
    });
    let files = emit(&service, &options()).unwrap();
    let mode = &files
        .iter()
        .find(|f| f.path.ends_with("/model/Mode.kt"))
        .unwrap()
        .contents;
    assert!(mode.contains("a*\u{200b}/ b/\u{200b}* c"), "{mode}");
    for file in files.iter().filter(|f| f.path.ends_with(".kt")) {
        assert_eq!(
            file.contents.matches("/*").count(),
            file.contents.matches("*/").count(),
            "{} has a stray comment delimiter",
            file.path
        );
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

/// A permission spelled as another's Kotlin constant is diagnosed against the
/// service, never renamed.
#[test]
fn colliding_permission_names_are_diagnosed() {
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
    for (symbol, value) in [
        ("READ", "graph:reread"),
        ("mailSend", "graph:mail"),
        ("mail_send", "graph:mail2"),
        ("_", "graph:underscore"),
    ] {
        let mut clash = graph.permissions[0].clone();
        clash.symbol = symbol.into();
        clash.value = value.into();
        graph.permissions.push(clash);
    }
    let diagnostics = emit(&service, &options())
        .err()
        .expect("a collision is diagnosed")
        .to_string();
    assert!(
        diagnostics.contains("shares the Kotlin constant `READ`"),
        "{diagnostics}"
    );
    assert!(
        diagnostics
            .contains("`mail_send` of `GraphPermission` shares the Kotlin constant `MAIL_SEND`"),
        "{diagnostics}"
    );
    assert!(
        diagnostics.contains("spells the Kotlin constant `_`, which Kotlin reserves"),
        "{diagnostics}"
    );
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
    let expected = r#"val `MAIL_SEND` = GraphPermission("graph:mail-send")"#;
    assert!(
        files.iter().any(|file| file.contents.contains(expected)),
        "no file spells `mail-send` as {expected}"
    );
}

#[test]
fn doc_links_are_kdoc_links() {
    let service =
        crucible_ir::project(&load("doc-links"), crucible_ir::Audience::External).unwrap();
    let options = Options {
        metadata: Default::default(),
        group_id: "example".into(),
        artifact_id: "links-client".into(),
        package_name: "example.links".into(),
        package_version: "0.0.0".into(),
        endpoint: None,
    };
    let files = emit(&service, &options).unwrap();
    let all: String = files.iter().map(|f| f.contents.as_str()).collect();
    let client = &files
        .iter()
        .find(|f| f.path.ends_with("/LinksClient.kt"))
        .unwrap()
        .contents;
    // Fully qualified references, labelled with the generated names.
    assert!(
        all.contains("A widget; [createWidget][example.links.LinksClient.createWidget] makes one."),
        "{all}"
    );
    assert!(
        all.contains(
            "The name [CreateWidgetInput.name][example.links.model.CreateWidgetInput.name] chose."
        ),
        "{all}"
    );
    assert!(all.contains("One of [Color][example.links.model.Color]; [Color.BLUE][example.links.model.Color.BLUE] by default."), "{all}");
    assert!(client.contains("Reads the [Widget][example.links.model.Widget] that [createWidget][example.links.LinksClient.createWidget] made, by [GetWidgetInput.widgetId][example.links.model.GetWidgetInput.widgetId],"), "{client}");
    assert!(
        client.contains("Fails with [WidgetError][example.links.model.WidgetError]."),
        "{client}"
    );
    // The service is the client; a resource, a prelude type, `[text][Name]`
    // and internal API are plain text, and code stays code.
    assert!(
        client.contains("read it back with the read call;"),
        "{client}"
    );
    assert!(
        client.contains("Gadget is a resource, [LinksClient][example.links.LinksClient] is this"),
        "{client}"
    );
    assert!(
        client.contains("String a prelude type. Internal: Reveal and Secret."),
        "{client}"
    );
    assert!(client.contains("`[NotALink]` in code"), "{client}");
    assert!(!all.contains(".Secret]") && !all.contains(".Reveal]") && !all.contains(".reveal]"));
}

#[test]
fn configured_error_documentation_keeps_unconfigured_runtime_unchanged() {
    let files = emit(&load("error-docs"), &options()).expect("configured errors are supported");
    let base = files
        .iter()
        .find(|file| file.path.ends_with("/ServiceError.kt"))
        .unwrap();
    assert!(base.contents.contains("docUrl"));
    let schema = files
        .iter()
        .find(|file| file.path.ends_with("schema.json"))
        .unwrap();
    assert!(schema.contents.contains("reason-access%2Fneeded"));
    let ordinary = emit(&weather(), &options()).unwrap();
    let base = ordinary
        .iter()
        .find(|file| file.path.ends_with("/ServiceError.kt"))
        .unwrap();
    assert!(!base.contents.contains("docUrl"));
}

#[test]
fn documentation_member_collision_is_diagnosed_only_when_configured() {
    let service = load_with("error-docs", |text| {
        text.replace("message: string", "docUrl: string")
    });
    let diagnostics = emit(&service, &options())
        .err()
        .expect("configured accessor collision");
    assert!(format!("{diagnostics:?}").contains("docUrl"));
    let service = load_with("error-docs", |text| {
        text.replace("message: string", "docUrl: string")
            .replace("    errorDocs \"https://docs.example.test/errors/\"\n", "")
    });
    emit(&service, &options()).expect("legacy modeled docUrl remains allowed");
}

/// The role registry (docs/roles.md §7 "Clients") from
/// `tests/models/roles-granted-by`: the `roles` package, checked in under
/// `tests/golden/roles/`. Public roles, scopes and permissions only,
/// whatever the audience, in catalogue order; each method's documentation
/// names the roles that grant it, even where every requirement is
/// internal. A model without roles gets no `roles` package.
#[test]
fn roles_match_goldens() {
    let full = load("roles-granted-by");
    let generated = |audience| {
        let projected = crucible_ir::project(&full, audience).unwrap();
        emit(&projected, &options()).unwrap()
    };
    let roles = |files: &[crucible_codegen_kotlin::File]| -> Vec<(String, String)> {
        files
            .iter()
            .filter(|f| f.path.contains("/roles/"))
            .map(|f| (f.path.clone(), f.contents.clone()))
            .collect()
    };
    let external = generated(crucible_ir::Audience::External);
    let files = roles(&external);
    assert!(!files.is_empty());
    assert_eq!(roles(&generated(crucible_ir::Audience::Internal)), files);
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/roles");
    let bless = std::env::var_os("CRUCIBLE_BLESS").is_some();
    if bless {
        let _ = fs::remove_dir_all(&root);
    }
    for (path, contents) in &files {
        for hidden in ["auditor", "backOffice", "note:purge", "workspace:audit"] {
            assert!(!contents.contains(hidden), "{path} names {hidden}");
        }
        let golden = root.join(path);
        if bless {
            fs::create_dir_all(golden.parent().unwrap()).unwrap();
            fs::write(&golden, contents).unwrap();
        }
        assert_eq!(
            fs::read_to_string(&golden)
                .unwrap_or_default()
                .replace("\r\n", "\n"),
            *contents,
            "{path}; rerun with CRUCIBLE_BLESS=1 and read the diff"
        );
    }
    let registry = &files
        .iter()
        .find(|(path, _)| path.ends_with("/roles/Roles.kt"))
        .unwrap()
        .1;
    let order: Vec<usize> = ["\"owner\",", "\"viewer\",", "\"editor\",", "\"archivist\","]
        .iter()
        .map(|v| registry.find(v).unwrap_or_else(|| panic!("{v}")))
        .collect();
    assert!(order.windows(2).all(|w| w[0] < w[1]), "{registry}");
    let client = external
        .iter()
        .map(|f| f.contents.as_str())
        .collect::<String>();
    assert!(client.contains("Granted by"), "no granted-by sentence");
    assert!(
        emit(&weather(), &options())
            .unwrap()
            .iter()
            .all(|f| !f.path.contains("/roles/"))
    );
}
