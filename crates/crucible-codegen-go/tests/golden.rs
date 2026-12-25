use crucible_codegen_go::{Options, emit, emit_without_permissions};
use crucible_ir::{ShapeId, ir::Service};

fn model_dir(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/models")
        .join(name)
}
fn weather() -> Service {
    crucible_lang::load_service(&model_dir("weather")).unwrap()
}

#[test]
fn response_stream_api_and_guide_match_goldens() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let service =
        crucible_lang::load_service(&root.join("../../tests/consumers/rust-stream-client/model"))
            .unwrap();
    let config = Options {
        module_path: "example.com/streams".into(),
        package_name: "streams".into(),
        endpoint: None,
        metadata: Default::default(),
    };
    let expected = ["README.md", "client.go"];
    let mut seen = Vec::new();
    for file in emit(&service, &config).unwrap() {
        if !expected.contains(&file.path.as_str()) {
            continue;
        }
        seen.push(file.path.clone());
        let path = root.join("tests/golden/streaming").join(&file.path);
        let contents = format!("{}\n", file.contents.trim_end());
        if std::env::var_os("CRUCIBLE_BLESS").is_some() {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, &contents).unwrap();
        }
        assert_eq!(
            std::fs::read_to_string(&path)
                .unwrap_or_default()
                .replace("\r\n", "\n"),
            contents,
            "{}",
            file.path
        );
    }
    // A renamed or dropped output must fail rather than skip its comparison,
    // and a golden no output matches any more is stale.
    seen.sort();
    assert_eq!(seen, expected, "streaming outputs");
    let mut checked_in: Vec<String> = std::fs::read_dir(root.join("tests/golden/streaming"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    checked_in.sort();
    assert_eq!(checked_in, expected, "stale streaming goldens");
}
/// The weather package with `edit` applied to every source file and `extra`
/// source appended to it.
fn weather_with(edit: impl Fn(&str) -> String, extra: &str) -> Service {
    let mut package = crucible_lang::load_package(&model_dir("weather")).unwrap();
    for file in &mut package.files {
        file.text = edit(&file.text);
    }
    package.files.push(crucible_lang::SourceFile {
        path: "extra.cru".to_owned(),
        text: extra.to_owned(),
    });
    let compiled = crucible_lang::compile(&package, None);
    let rendered = compiled.render();
    compiled
        .service
        .unwrap_or_else(|| panic!("the model compiles:\n{rendered}"))
}
/// The weather service with its shape `shape` spelled `name`.
fn weather_renamed(shape: &str, name: &str) -> Service {
    let mut service = weather();
    service.rename_shape(&ShapeId::new("example.weather", shape), name);
    service
}

#[test]
fn service_exception_is_exported_with_go_type_spelling() {
    let mut service = weather();
    service.id = crucible_ir::ShapeId::new("example.weather", "weather_api");
    let files = emit(
        &service,
        &Options {
            metadata: Default::default(),
            module_path: "example.com/weather".into(),
            package_name: "weather".into(),
            endpoint: None,
        },
    )
    .unwrap();
    let runtime = &files
        .iter()
        .find(|file| file.path == "runtime.go")
        .unwrap()
        .contents;
    assert!(runtime.contains("type WeatherApiException interface"));
}
use std::{fs, path::Path};

#[test]
fn service_client_and_constructor_names_cannot_collide_with_models() {
    for name in ["WeatherClient", "NewWeatherClient"] {
        let service = weather_renamed("CitySummary", name);
        let diagnostics = emit(
            &service,
            &Options {
                metadata: Default::default(),
                module_path: "example.com/weather".into(),
                package_name: "weather".into(),
                endpoint: None,
            },
        )
        .err()
        .unwrap();
        assert!(
            diagnostics
                .to_string()
                .contains("collides with another declaration")
        );
    }
}

#[test]
fn weather_output_is_deterministic() {
    let service = weather();
    let options = Options {
        metadata: Default::default(),
        module_path: "example.com/weather".into(),
        package_name: "weather".into(),
        endpoint: Some("https://weather.example".into()),
    };
    let first = emit(&service, &options).unwrap();
    let second = emit(&service, &options).unwrap();
    assert_eq!(
        first
            .iter()
            .map(|f| (&f.path, &f.contents))
            .collect::<Vec<_>>(),
        second
            .iter()
            .map(|f| (&f.path, &f.contents))
            .collect::<Vec<_>>()
    );
}

#[test]
fn invalid_package_configuration_is_collected() {
    let service = weather();
    let errors = emit(
        &service,
        &Options {
            metadata: Default::default(),
            module_path: "bad\nmodule".into(),
            package_name: "type".into(),
            endpoint: None,
        },
    )
    .err()
    .unwrap();
    assert_eq!(errors.len(), 2, "{errors}");
}

#[test]
fn accessor_names_do_not_collide_with_fields_or_other_accessors() {
    let service = weather_with(
        |text| {
            text.replace(
                "location?: Location",
                "location?: Location\n        setName?: string\n        getName?: string",
            )
        },
        "",
    );
    let files = emit(
        &service,
        &Options {
            metadata: Default::default(),
            module_path: "example.com/weather".into(),
            package_name: "weather".into(),
            endpoint: None,
        },
    )
    .unwrap();
    let models = &files
        .iter()
        .find(|f| f.path == "models.go")
        .unwrap()
        .contents;
    assert!(models.contains("func (m *CreateCityInput) SetName2(value CityName)"));
    assert!(models.contains("func (m *CreateCityInput) GetName2() CityName"));
    assert!(models.contains("func (m *CreateCityInput) SetSetName(value string)"));
}

#[test]
fn clearable_inputs_match_golden() {
    let service = crucible_lang::load_service(&model_dir("clearable-snippets")).unwrap();
    let options = Options {
        metadata: Default::default(),
        module_path: "example.com/clearable".into(),
        package_name: "clearable".into(),
        endpoint: None,
    };
    let models = emit(&service, &options)
        .unwrap()
        .into_iter()
        .find(|file| file.path == "models.go")
        .unwrap();
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/clearable/models.go");
    if std::env::var_os("CRUCIBLE_BLESS").is_some() {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, format!("{}\n", models.contents.trim_end())).unwrap();
    }
    assert_eq!(
        fs::read_to_string(path)
            .unwrap()
            .replace("\r\n", "\n")
            .trim_end(),
        models.contents.trim_end()
    );
    let surface = crucible_codegen_go::surface(&service, &options);
    assert!(
        surface.operations["example.clearable#Clear"]
            .snippet
            .contains("input.ClearDescription()")
    );
    assert!(
        surface.operations["example.clearable#Collision"]
            .snippet
            .contains("input.ClearDescription2()")
    );
}

#[test]
fn clearing_one_member_preserves_a_value_for_another_clearable_member() {
    let mut package = crucible_lang::load_package(&model_dir("clearable-snippets")).unwrap();
    for source in &mut package.files {
        source.text = source
            .text
            .replace("other?: string", "clearable label?: string")
            .replace("other: \"keep\"", "label: \"keep\"");
    }
    let compiled = crucible_lang::compile(&package, None);
    let service = compiled
        .service
        .as_ref()
        .unwrap_or_else(|| panic!("{}", compiled.render()));
    let options = Options {
        metadata: Default::default(),
        module_path: "example.com/clearable".into(),
        package_name: "clearable".into(),
        endpoint: None,
    };
    let surface = crucible_codegen_go::surface(service, &options);
    let snippet = &surface.operations["example.clearable#Clear"].snippet;
    assert_eq!(
        snippet
            .lines()
            .map(str::trim)
            .filter(|line| line.starts_with("input.Clear"))
            .collect::<Vec<_>>(),
        ["input.ClearDescription()"]
    );
    assert!(
        snippet.contains("Label: clearable.Some(\"keep\")"),
        "{snippet}"
    );
}

#[test]
fn paginated_snippet_clears_the_input_before_opening_the_paginator() {
    let mut package = crucible_lang::load_package(&model_dir("clearable-snippets")).unwrap();
    for source in &mut package.files {
        source.text = source.text
            .replace("operation Clear {\n    http PATCH \"/notes\"", "readonly operation Clear {\n    http POST \"/notes\"\n    paginated(inputToken: pageToken, outputToken: pageToken, items: items)")
            .replace("        other?: string\n    }", "        other?: string\n        pageToken?: string\n    }\n    output { items: Items pageToken?: string }");
        source.text.push_str("\nlist Items: string\n");
    }
    let compiled = crucible_lang::compile(&package, None);
    let service = compiled
        .service
        .as_ref()
        .unwrap_or_else(|| panic!("{}", compiled.render()));
    let options = Options {
        metadata: Default::default(),
        module_path: "example.com/clearable".into(),
        package_name: "clearable".into(),
        endpoint: None,
    };
    let surface = crucible_codegen_go::surface(service, &options);
    let snippet = surface.operations["example.clearable#Clear"]
        .paginated_snippet
        .as_deref()
        .unwrap();
    assert!(
        snippet.find("input.ClearDescription()").unwrap()
            < snippet.find("client.ClearPages(input)").unwrap()
    );
}

#[test]
fn weather_matches_goldens() {
    let service = weather();
    let files = emit(
        &service,
        &Options {
            metadata: Default::default(),
            module_path: "example.com/weather".into(),
            package_name: "weather".into(),
            endpoint: Some("https://weather.example".into()),
        },
    )
    .unwrap();
    for file in files {
        if matches!(
            file.path.as_str(),
            "runtime.go" | "stream.go" | "auth.go" | "policy.go" | "telemetry.go"
        ) {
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

fn policy_options() -> Options {
    Options {
        metadata: Default::default(),
        module_path: "example.com/policy".into(),
        package_name: "policy".into(),
        endpoint: None,
    }
}

#[test]
fn policy_models_generate_with_the_policy_runtime() {
    let service = crucible_lang::load_service(&model_dir("runtime-policy")).unwrap();
    let files = emit(
        &service,
        &Options {
            metadata: Default::default(),
            module_path: "example.com/policy".into(),
            package_name: "policy".into(),
            endpoint: None,
        },
    )
    .unwrap();
    for runtime in ["policy.go", "telemetry.go"] {
        assert!(files.iter().any(|f| f.path == runtime), "{runtime}");
    }
}

#[test]
fn runtime_policy_names_cannot_collide_with_models() {
    for name in [
        "RetryMode",
        "TelemetryHook",
        "AttemptFinishedEvent",
        "Clock",
    ] {
        let service = weather_renamed("CitySummary", name);
        let diagnostics = emit(&service, &policy_options()).err().unwrap();
        assert!(
            diagnostics
                .to_string()
                .contains("collides with another declaration"),
            "{name}"
        );
    }
}

#[test]
fn documentation_and_formatting_use_the_lowered_contract() {
    let service = crucible_lang::load_service(&model_dir("client-docs")).unwrap();
    let files = emit(
        &service,
        &Options {
            metadata: Default::default(),
            module_path: "example.com/docs".into(),
            package_name: "docs".into(),
            endpoint: None,
        },
    )
    .unwrap();
    let models = &files
        .iter()
        .find(|f| f.path.ends_with("models.go"))
        .unwrap()
        .contents;
    let client = &files
        .iter()
        .find(|f| f.path.ends_with("client.go"))
        .unwrap()
        .contents;
    assert!(models.contains("https://example.com"));
    assert!(models.contains("line two"));
    assert!(models.contains("Label marker."));
    assert!(client.contains("Modeled errors: Problem"));
    assert!(client.contains("Construct") || client.contains("Construct with"));
    assert!(models.contains("String() string"));
}

#[test]
fn representation_method_collisions_are_diagnosed() {
    let service = crucible_lang::load_service(&model_dir("client-docs-go-collisions")).unwrap();
    let diagnostics = emit(
        &service,
        &Options {
            metadata: Default::default(),
            module_path: "example.com/docs".into(),
            package_name: "docs".into(),
            endpoint: None,
        },
    )
    .err()
    .unwrap();
    assert!(
        diagnostics
            .to_string()
            .contains("member collides with a Go model field or method")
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
    for file in emit(
        &service,
        &Options {
            metadata: Default::default(),
            module_path: "example.com/leyline".into(),
            package_name: "leyline".into(),
            endpoint: None,
        },
    )
    .unwrap()
    {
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

/// The typed permissions fixture (`tests/fixtures/permissions`) projected for
/// a client, as `crucible generate` lowers it.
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

/// The fixture with a permission `{symbol}` added to `graph`, whose name
/// the language spells like an existing one's.
fn permissions_with(symbol: &str) -> crucible_ir::ir::Service {
    let mut service = permissions_service();
    let graph = service
        .permissions
        .values_mut()
        .find(|resource| resource.name == "graph")
        .unwrap();
    let mut twin = graph.permissions[0].clone();
    twin.symbol = symbol.into();
    twin.value = "graph:twin".into();
    twin.alias_of = None;
    graph.permissions.push(twin);
    service
}

#[test]
fn permission_constants_that_go_spells_alike_are_diagnosed() {
    let options = Options {
        metadata: Default::default(),
        module_path: "example.com/leyline".into(),
        package_name: "leyline".into(),
        endpoint: None,
    };
    let constant = emit(&permissions_with("Read"), &options).err().unwrap();
    assert!(
        constant
            .to_string()
            .contains("spells the Go constant `GraphPermissionRead`"),
        "{constant}"
    );
    // A package that embeds the client and never names a permission (the
    // Terraform provider) neither checks the permissions nor ships them.
    let embedded = emit_without_permissions(&permissions_with("Read"), &options).unwrap();
    assert!(!embedded.iter().any(|f| f.path.starts_with("permissions/")));
    // Without permissions there is no sub-package.
    let service = weather();
    let files = emit(&service, &options).unwrap();
    assert!(!files.iter().any(|f| f.path.starts_with("permissions/")));
}

/// The role registry (docs/roles.md §7 "Clients") from
/// `tests/models/roles-granted-by`: the `roles` sub-package, open `Role`
/// and `Scope` types and `Roles` in catalogue order, public roles, scopes
/// and permissions only, whatever the audience; checked in as
/// `tests/golden/roles/roles/roles.go`.
#[test]
fn role_registry_matches_golden() {
    let service = crucible_lang::load_service(&model_dir("roles-granted-by")).unwrap();
    let options = Options {
        metadata: Default::default(),
        module_path: "example.com/notes".into(),
        package_name: "notes".into(),
        endpoint: None,
    };
    let roles = |audience| {
        let projected = crucible_ir::project(&service, audience).unwrap();
        emit(&projected, &options)
            .unwrap()
            .into_iter()
            .find(|f| f.path == "roles/roles.go")
            .expect("a roles sub-package")
            .contents
    };
    let external = roles(crucible_ir::Audience::External);
    assert_eq!(roles(crucible_ir::Audience::Internal), external);
    for hidden in ["auditor", "backOffice", "note:purge", "workspace:audit"] {
        assert!(!external.contains(hidden), "{hidden}");
    }
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/roles/roles/roles.go");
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
    // A model without roles gets no sub-package, and the embedded client
    // (the Terraform provider) none either.
    let files = emit(&weather(), &options).unwrap();
    assert!(!files.iter().any(|f| f.path.starts_with("roles/")));
    let embedded = emit_without_permissions(
        &crucible_ir::project(&service, crucible_ir::Audience::External).unwrap(),
        &options,
    )
    .unwrap();
    assert!(!embedded.iter().any(|f| f.path.starts_with("roles/")));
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
    let files = emit(
        &service,
        &Options {
            metadata: Default::default(),
            module_path: "example.com/leyline".into(),
            package_name: "leyline".into(),
            endpoint: None,
        },
    )
    .unwrap();
    let expected = r#"GraphPermissionMailSend"#;
    assert!(
        files.iter().any(|file| file.contents.contains(expected)),
        "no file spells `mail-send` as {expected}"
    );
}

#[test]
fn error_documentation_is_opt_in_and_does_not_reserve_model_doc_url() {
    let options = Options {
        metadata: Default::default(),
        module_path: "example.com/troubleshooting".into(),
        package_name: "troubleshooting".into(),
        endpoint: None,
    };
    let service = crucible_lang::load_service(&model_dir("error-docs")).unwrap();
    let files = emit(&service, &options).expect("error documentation is supported");
    let runtime = &files
        .iter()
        .find(|file| file.path == "runtime.go")
        .unwrap()
        .contents;
    assert!(runtime.contains("DocURL string"));
    assert!(runtime.contains("ReasonMember *string"));
    assert!(!runtime.contains("BEGIN ERROR DOCUMENTATION"));
    let mut collision = service.clone();
    let crucible_ir::ir::Shape::Structure(denied) = collision
        .shapes
        .get_mut(&ShapeId::new("example.error_docs", "Denied"))
        .unwrap()
    else {
        unreachable!()
    };
    denied.members[0].name = "docURL".into();
    emit(&collision, &options).expect("modeled DocURL lives separately from response metadata");
    let files = emit(&weather(), &options).unwrap();
    let runtime = &files
        .iter()
        .find(|file| file.path == "runtime.go")
        .unwrap()
        .contents;
    assert!(!runtime.contains("DocURL"));
    assert!(!runtime.contains("BEGIN ERROR DOCUMENTATION"));
}

#[test]
fn streaming_guide_is_emitted_without_modeled_errors() {
    let mut service = crucible_lang::load_service(&model_dir("server-stream")).unwrap();
    for operation in &mut service.operations {
        operation.errors.clear();
    }
    let opts = Options {
        metadata: Default::default(),
        module_path: "example.com/streams".into(),
        package_name: "streams".into(),
        endpoint: None,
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
        readme.contains("Streaming calls return *ResponseStream[Item]."),
        "{readme}"
    );
    assert!(agents.contains("- Response streams:"), "{agents}");
    assert!(
        agents.contains("Streaming calls return *ResponseStream[Item]."),
        "{agents}"
    );
    let doc = crucible_codegen_go::guide_document(&service, &opts);
    assert!(
        doc.sections.iter().any(|section| section.id == "streaming"
            && section
                .markdown
                .contains("Streaming calls return *ResponseStream[Item].")),
        "{:?}",
        doc.sections
    );
}
