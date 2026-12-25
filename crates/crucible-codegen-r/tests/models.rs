use crucible_codegen_r::{Options, emit};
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
fn options() -> Options {
    Options {
        metadata: Default::default(),
        package_name: "weather.client".into(),
        package_version: "0.0.0".into(),
        endpoint: None,
    }
}
#[test]
fn weather_package_is_deterministic() {
    let service = weather();
    let files = emit(&service, &options()).unwrap();
    let snapshot = files
        .iter()
        .filter(|f| {
            !["R/json.R", "R/types.R", "R/codec.R", "R/runtime.R"].contains(&f.path.as_str())
        })
        .map(|f| format!("=== {} ===\n{}\n", f.path, f.contents))
        .collect::<String>();
    let snapshot = format!("{}\n", snapshot.trim_end());
    let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/package.txt");
    if std::env::var_os("CRUCIBLE_BLESS").is_some() {
        fs::create_dir_all(golden.parent().unwrap()).unwrap();
        fs::write(&golden, &snapshot).unwrap();
    }
    assert_eq!(
        snapshot,
        fs::read_to_string(golden).unwrap().replace("\r\n", "\n")
    );
    let again = emit(&service, &options()).unwrap();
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
}

#[test]
fn streaming_packages_emit_pull_iteration_and_native_transport() {
    let mut service = load("server-stream");
    for operation in &mut service.operations {
        operation.errors.clear();
    }
    let files = emit(&service, &options()).unwrap();
    let output = |path| {
        files
            .iter()
            .find(|file| file.path == path)
            .map(|file| file.contents.as_str())
            .unwrap_or_else(|| panic!("missing {path}"))
    };
    assert!(output("R/client.R").contains(".crucible_streaming"));
    assert!(output("R/runtime.R").contains("max_stream_event_bytes = 1048576L"));
    assert!(output("R/zzz-schema.R").contains(r#"\"serverStream\":true"#));
    assert!(output("src/clock.c").contains("&crucible_stream_poll"));
    assert!(output("DESCRIPTION").contains("SystemRequirements: libcurl"));
    assert!(output("README.md").contains("## Response streams"));
    assert!(output("inst/AGENTS.md").contains("- Response streams:"));
    let surface = crucible_codegen_r::surface(&service, &options());
    for op in service
        .operations
        .iter()
        .filter(|op| op.response_mode == crucible_ir::ir::ResponseMode::ServerStream)
    {
        let entry = &surface.operations[&op.id.to_string()];
        assert_eq!(entry.output.as_ref().unwrap().style, "pull-iterator");
        assert!(entry.snippet.contains("stream$next_item()"));
        assert!(entry.snippet.contains("finally = stream$close()"));
    }

    let buffered = emit(&weather(), &options()).unwrap();
    assert!(buffered.iter().all(|file| {
        !["R/stream.R", "src/stream.c", "src/Makevars"].contains(&file.path.as_str())
            && !file.contents.contains("max_stream_event_bytes = 1048576L")
    }));
}
#[test]
fn invalid_metadata_and_collisions_are_diagnosed() {
    let service = weather();
    for name in [
        "x",
        "../escape",
        "bad_name",
        "bad-name",
        "1client",
        "client.",
    ] {
        let mut config = options();
        config.package_name = name.into();
        assert!(emit(&service, &config).is_err());
    }
    for version in ["1", "1.2\nImports: evil", "1.a", "1..2"] {
        let mut config = options();
        config.package_version = version.into();
        assert!(emit(&service, &config).is_err());
    }
    let service = weather_with(|text| {
        text.replace("CitySummary", "WeatherClient").replace(
            "        clientToken?: string\n",
            "        clientToken?: string\n        httpURL?: string\n        http_url?: string\n",
        )
    });
    let diagnostic = emit(&service, &options()).err().unwrap().to_string();
    assert!(diagnostic.contains("model export"));
    assert!(diagnostic.contains("member name"));
}

#[test]
fn runtime_names_and_static_nul_are_diagnosed() {
    for name in [
        "startsWith",
        "substring",
        "endsWith",
        "isTRUE",
        "seq_len",
        "seq_along",
        "suppressWarnings",
        "C_crucible_now",
    ] {
        let service = weather_with(|text| text.replace("CitySummary", name));
        assert!(emit(&service, &options()).is_err(), "{name}");
    }
    let static_nul = r#"document = {"bad\u{0}key": "value"}"#;
    let service = weather_with(|text| {
        text.replace(
            "    id: CityId\n",
            &format!("    id: CityId\n    staticNul: {static_nul}\n"),
        )
    });
    let diagnostic = emit(&service, &options()).err().unwrap().to_string();
    assert!(diagnostic.contains("CitySummary$staticNul"));
    assert!(diagnostic.contains("NUL"));
    let service = weather();
    let mut config = options();
    config.endpoint = Some("https://example.invalid/\0".into());
    assert!(emit(&service, &config).is_err());
}

#[test]
fn head_request_bodies_are_diagnosed() {
    let mut service = weather();
    service
        .operations
        .iter_mut()
        .find(|operation| operation.name() == "CreateCity")
        .unwrap()
        .method = "HEAD".into();
    assert!(
        emit(&service, &options())
            .err()
            .unwrap()
            .to_string()
            .contains("HEAD")
    );
}

#[test]
fn documentation_and_sensitive_debug_metadata_are_emitted_from_ir() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/models/weather");
    let mut package = crucible_lang::load_package(&dir).unwrap();
    for file in &mut package.files {
        file.text = file.text.replace("\r\n", "\n").replace(
            "        clientToken?: string\n",
            "        clientToken?: string\n        debugModel?: DebugModel\n",
        );
    }
    package.files.push(crucible_lang::SourceFile {
        path: "native-docs.cru".to_owned(),
        text: include_str!("../../../tests/conformance/native-docs.cru").to_owned(),
    });
    let compiled = crucible_lang::compile(&package, None);
    let rendered = compiled.render();
    let service = compiled
        .service
        .unwrap_or_else(|| panic!("the model compiles:\n{rendered}"));
    let files = emit(&service, &options()).unwrap();
    let text = files
        .iter()
        .map(|file| file.contents.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("A **documented** value."));
    assert!(text.contains("A sensitive member."));
    assert!(text.contains("Known secret value."));
    assert!(text.contains("@@param"));
    assert!(text.contains("S3method(format, crucible_model)"));
    assert!(text.contains("Sensitive Data Redacted"));
}

#[test]
fn model_names_cannot_collide_with_package_documentation() {
    for name in [
        "client",
        "operations",
        "runtime",
        "Client",
        "Operations",
        "Runtime",
    ] {
        let service = weather_with(|text| {
            let text = text.replace(
                "        clientToken?: string\n",
                &format!("        clientToken?: string\n        value?: {name}\n"),
            );
            if text.contains("service Weather") {
                text + &format!("\nstructure {name} {{\n}}\n")
            } else {
                text
            }
        });
        let diagnostics = emit(&service, &options()).err().unwrap().to_string();
        assert!(
            diagnostics.contains("R model export name collision"),
            "{name}: {diagnostics}"
        );
    }
}

#[test]
fn models_differing_only_in_case_from_runtime_exports_keep_runtime_aliases() {
    let service = weather_with(|text| {
        let text = text.replace(
            "        clientToken?: string\n",
            "        clientToken?: string\n        tsValue?: Timestamp\n        longValue?: Long\n        unsetValue?: Unset\n",
        );
        if text.contains("service Weather") {
            text + "\nstructure Timestamp {}\nstructure Long {}\nstructure Unset {}\n"
        } else {
            text
        }
    });
    let files = emit(&service, &options()).unwrap();
    let file = |path: &str| {
        files
            .iter()
            .find(|file| file.path == path)
            .unwrap_or_else(|| panic!("missing {path}"))
            .contents
            .as_str()
    };
    let namespace = file("NAMESPACE");
    let client_rd = file("man/client.Rd");
    for (model, runtime) in [
        ("Timestamp", "timestamp"),
        ("Long", "long"),
        ("Unset", "UNSET"),
    ] {
        assert!(namespace.contains(&format!("export(\"{model}\")")));
        assert!(namespace.contains(&format!("export(\"{runtime}\")")));
        assert!(file(&format!("man/{model}.Rd")).contains(&format!("\\alias{{{model}}}\n")));
        assert!(
            !client_rd.contains(&format!("\\alias{{{model}}}\n")),
            "man/client.Rd should not repeat model alias {model}:\n{client_rd}"
        );
        assert!(
            client_rd.contains(&format!("\\alias{{{runtime}}}\n")),
            "man/client.Rd dropped runtime alias {runtime}:\n{client_rd}"
        );
    }

    // Two models whose names differ only in case still collide in the R
    // generator because their .Rd and R/model-*.R file names clash on
    // case-insensitive file systems.
    let mut colliding = service;
    let upper = crucible_ir::ShapeId::new("example.weather", "TIMESTAMP");
    let ts_shape = colliding
        .shapes
        .get(&crucible_ir::ShapeId::new("example.weather", "Timestamp"))
        .unwrap()
        .clone();
    colliding.shapes.insert(upper, ts_shape);
    let diagnostics = emit(&colliding, &options()).err().unwrap().to_string();
    assert!(
        diagnostics.contains("R model export name collision"),
        "{diagnostics}"
    );
}
