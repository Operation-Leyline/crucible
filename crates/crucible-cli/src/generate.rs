use super::{
    MiddlewareArg, Target, lower_cru, lower_for_audience, lower_for_client,
    lower_with_capabilities, output, select,
};

pub(super) fn generate(target: Target, audience: crucible_codegen::Audience) -> Result<(), String> {
    match target {
        Target::Docs {
            source,
            out,
            sdks,
            sdk_versions,
            openapi,
            endpoint,
            schemas,
            all_releases,
        } => {
            let mut versions = crucible_codegen::sdks::Versions::new();
            for entry in &sdk_versions {
                match entry.split_once('=') {
                    Some((name, version)) if !name.is_empty() && !version.is_empty() => {
                        if versions
                            .insert(name.to_owned(), version.to_owned())
                            .is_some()
                        {
                            return Err(format!("--sdk-version names {name} twice"));
                        }
                    }
                    _ => return Err(format!("--sdk-version {entry}: expected NAME=VERSION")),
                }
            }
            if all_releases && source.api_version.is_some() {
                return Err(
                    "--all-releases documents every supported release; leave out --api-version"
                        .into(),
                );
            }
            // Checked first: the SDK file must declare this reference's
            // model, not another that happens to share its service ID.
            let sdks = sdks
                .map(|path| {
                    let file =
                        crucible_codegen::sdk::load(&path).map_err(|errors| errors.to_string())?;
                    let declared = file.join(&file.model);
                    let same = match (declared.canonicalize(), source.model.canonicalize()) {
                        (Ok(a), Ok(b)) => a == b,
                        _ => false,
                    };
                    if same {
                        Ok(file)
                    } else {
                        Err(format!(
                            "{} declares SDKs for the model {}, not {}",
                            path.display(),
                            declared.display(),
                            source.model.display()
                        ))
                    }
                })
                .transpose()?;
            // As in a build: documentation and infrastructure check no
            // client capabilities, only what their generators support.
            let full = select(lower_cru(&source, true)?, &source)?;
            let mut options = crucible_codegen_docs::Options::default();
            options.schemas = schemas.into();
            let files = if all_releases {
                crucible_codegen_docs::generate_releases(&full, audience, &options)
            } else {
                crucible_ir::project(&full, audience)
                    .and_then(|service| crucible_codegen_docs::generate_with(&service, &options))
            }
            .map_err(|e| e.to_string())?;
            let mut files = files
                .into_iter()
                .map(|file| crucible_codegen::File {
                    path: file.path,
                    contents: file.contents,
                })
                .collect::<Vec<_>>();
            if let Some(file) = sdks {
                if all_releases {
                    // Each release's reference describes that release's SDKs.
                    files.extend(each_release(&full, |release, line| {
                        let mut sdks =
                            crucible_codegen::sdks::file_at(&file, line, audience, &versions)?;
                        sdks.path = format!(
                            "{}/{}",
                            crucible_codegen_docs::release_directory(release),
                            sdks.path
                        );
                        Ok(vec![sdks])
                    })?);
                } else {
                    files.push(crucible_codegen::sdks::file_at(
                        &file, &full, audience, &versions,
                    )?);
                }
            }
            if openapi {
                let document = |service: &crucible_ir::ir::Service| {
                    let options = crucible_codegen::OpenApiOptions {
                        endpoint: endpoint.clone(),
                    };
                    crucible_codegen::Generator::OpenApi(options)
                        .emit_for_audience(service, audience)
                        .map_err(|diagnostics| format!("cannot generate OpenAPI:\n{diagnostics}"))
                };
                if all_releases {
                    // Each release's reference holds that release's document.
                    files.extend(each_release(&full, |release, line| {
                        let mut files = document(line)?;
                        for file in &mut files {
                            file.path = format!(
                                "{}/{}",
                                crucible_codegen_docs::release_directory(release),
                                file.path
                            );
                        }
                        Ok(files)
                    })?);
                } else {
                    files.extend(document(&full)?);
                }
            }
            crucible_codegen::write(&out, &files).map_err(|e| e.to_string())?;
            println!("wrote API reference to {}", out.display());
            Ok(())
        }
        Target::JsonSchema { source, out, shape } => {
            let service = lower_for_audience(
                &source,
                audience,
                &crucible_codegen_jsonschema::capabilities(),
            )?;
            let document = crucible_codegen_jsonschema::generate(
                &service,
                &crucible_codegen_jsonschema::Options { shape },
            )
            .map_err(|diagnostics| format!("cannot generate JSON Schema:\n{diagnostics}"))?;
            std::fs::write(&out, document)
                .map_err(|error| format!("cannot write {}: {error}", out.display()))?;
            println!("wrote {}", out.display());
            Ok(())
        }
        Target::Openapi {
            source,
            out,
            endpoint,
        } => {
            let service =
                lower_for_audience(&source, audience, &crucible_codegen_openapi::capabilities())?;
            let document = crucible_codegen_openapi::generate(
                &service,
                &crucible_codegen_openapi::Options { endpoint },
            )
            .map_err(|diagnostics| format!("cannot generate OpenAPI:\n{diagnostics}"))?;
            std::fs::write(&out, document)
                .map_err(|error| format!("cannot write {}: {error}", out.display()))?;
            println!("wrote {}", out.display());
            Ok(())
        }
        Target::Cdk {
            source,
            bindings,
            config,
            out,
        } => {
            let service =
                crucible_ir::project(&select(lower_cru(&source, true)?, &source)?, audience)
                    .map_err(|d| d.to_string())?;
            let bindings = read_config(&bindings)?;
            let options = read_config(&config)?;
            let plan = crucible_codegen_infra::resolve(&service, &bindings)
                .map_err(|d| format!("invalid provisioning bindings:\n{d}"))?;
            let files = crucible_codegen_cdk::emit(&service, &plan, &options)
                .map_err(|d| format!("cannot generate CDK constructs:\n{d}"))?;
            output::write(
                &out,
                files.iter().map(|f| (f.path.as_str(), f.contents.as_str())),
            )
            .map_err(|e| format!("cannot write {}: {e}", out.display()))?;
            println!("wrote {} files to {}", files.len(), out.display());
            Ok(())
        }
        Target::Terraform {
            source,
            bindings,
            module_path,
            provider_name,
            provider_address,
            out,
        } => {
            let service =
                crucible_ir::project(&select(lower_cru(&source, true)?, &source)?, audience)
                    .map_err(|d| d.to_string())?;
            let bindings = read_config(&bindings)?;
            let plan = crucible_codegen_infra::resolve(&service, &bindings)
                .map_err(|d| format!("invalid provisioning bindings:\n{d}"))?;
            let options = crucible_codegen_terraform::Options {
                module_path,
                provider_name,
                provider_address,
            };
            let files = crucible_codegen_terraform::emit(&service, &plan, &options)
                .map_err(|d| format!("cannot generate Terraform provider:\n{d}"))?;
            output::write(
                &out,
                files.iter().map(|f| (f.path.as_str(), f.contents.as_str())),
            )
            .map_err(|e| format!("cannot write {}: {e}", out.display()))?;
            println!("wrote {} files to {}", files.len(), out.display());
            Ok(())
        }
        Target::Cli {
            source,
            out,
            bin_name,
            package_version,
            endpoint,
            runtime_path,
        } => {
            let service =
                lower_for_client(&source, audience, &crucible_ir::Capabilities::default())?;
            let runtime_path = runtime_path.canonicalize().map_err(|error| {
                format!(
                    "cannot resolve runtime path {}: {error}",
                    runtime_path.display()
                )
            })?;
            for name in ["crucible-client-runtime-rust", "crucible-cli-runtime"] {
                if !runtime_path
                    .join("crates")
                    .join(name)
                    .join("Cargo.toml")
                    .is_file()
                {
                    return Err(format!(
                        "{} is not a Crucible checkout: missing crates/{name}/Cargo.toml",
                        runtime_path.display()
                    ));
                }
            }
            let files = crucible_codegen_cli::emit(
                &service,
                &crucible_codegen_cli::Options {
                    bin_name,
                    package_version,
                    endpoint,
                    runtime_path: Some(runtime_path),
                },
            )
            .map_err(|diagnostics| format!("cannot generate the service CLI:\n{diagnostics}"))?;
            output::write(
                &out,
                files
                    .iter()
                    .map(|file| (file.path.as_str(), file.contents.as_str())),
            )
            .map_err(|error| format!("cannot write {}: {error}", out.display()))?;
            println!("wrote {} files to {}", files.len(), out.display());
            Ok(())
        }
        Target::Ruby {
            source,
            out,
            package_name,
            module_name,
            package_version,
            endpoint,
        } => {
            let service =
                lower_for_client(&source, audience, &crucible_codegen_ruby::capabilities())?;
            let client = crucible_codegen::Client::Ruby(crucible_codegen::RubyOptions {
                metadata: Default::default(),
                package_name,
                module_name,
                package_version,
                endpoint,
            });
            let files = client
                .emit_for_audience(&service, audience)
                .map_err(|d| format!("cannot generate the Ruby client:\n{d}"))?;
            crucible_codegen::write(&out, &files)
                .map_err(|e| format!("cannot write {}: {e}", out.display()))?;
            println!("wrote {} files to {}", files.len(), out.display());
            Ok(())
        }
        Target::C {
            source,
            out,
            package_name,
            prefix,
            package_version,
            endpoint,
        } => {
            let service = lower_for_client(&source, audience, &crucible_codegen_c::capabilities())?;
            let client = crucible_codegen::Client::C(crucible_codegen::COptions {
                metadata: Default::default(),
                package_name,
                prefix,
                package_version,
                endpoint,
            });
            let files = client
                .emit_for_audience(&service, audience)
                .map_err(|d| format!("cannot generate the C client:\n{d}"))?;
            crucible_codegen::write(&out, &files)
                .map_err(|e| format!("cannot write {}: {e}", out.display()))?;
            println!("wrote {} files to {}", files.len(), out.display());
            Ok(())
        }
        Target::R {
            source,
            out,
            package_name,
            package_version,
            endpoint,
        } => {
            let service = lower_for_client(&source, audience, &crucible_codegen_r::capabilities())?;
            let client = crucible_codegen::Client::R(crucible_codegen::ROptions {
                metadata: Default::default(),
                package_name,
                package_version,
                endpoint,
            });
            let files = client
                .emit_for_audience(&service, audience)
                .map_err(|d| format!("cannot generate the R client:\n{d}"))?;
            crucible_codegen::write(&out, &files)
                .map_err(|e| format!("cannot write {}: {e}", out.display()))?;
            println!("wrote {} files to {}", files.len(), out.display());
            Ok(())
        }
        Target::Cpp {
            source,
            out,
            package_name,
            namespace,
            package_version,
            endpoint,
        } => {
            let service =
                lower_for_client(&source, audience, &crucible_codegen_cpp::capabilities())?;
            let client = crucible_codegen::Client::Cpp(crucible_codegen::CppOptions {
                metadata: Default::default(),
                package_name,
                namespace,
                package_version,
                endpoint,
            });
            let files = client
                .emit_for_audience(&service, audience)
                .map_err(|d| format!("cannot generate the C++ client:\n{d}"))?;
            crucible_codegen::write(&out, &files)
                .map_err(|e| format!("cannot write {}: {e}", out.display()))?;
            println!("wrote {} files to {}", files.len(), out.display());
            Ok(())
        }
        Target::Php {
            source,
            out,
            package_name,
            namespace,
            package_version,
            endpoint,
        } => {
            let service =
                lower_for_client(&source, audience, &crucible_codegen_php::capabilities())?;
            let client = crucible_codegen::Client::Php(crucible_codegen::PhpOptions {
                metadata: Default::default(),
                package_name,
                namespace,
                package_version,
                endpoint,
            });
            let files = client
                .emit_for_audience(&service, audience)
                .map_err(|d| format!("cannot generate the PHP client:\n{d}"))?;
            crucible_codegen::write(&out, &files)
                .map_err(|e| format!("cannot write {}: {e}", out.display()))?;
            println!("wrote {} files to {}", files.len(), out.display());
            Ok(())
        }
        Target::Dart {
            source,
            out,
            package_name,
            package_version,
            endpoint,
        } => {
            let service =
                lower_for_client(&source, audience, &crucible_codegen_dart::capabilities())?;
            let client = crucible_codegen::Client::Dart(crucible_codegen::DartOptions {
                metadata: Default::default(),
                package_name,
                package_version,
                endpoint,
            });
            let files = client
                .emit_for_audience(&service, audience)
                .map_err(|d| format!("cannot generate the Dart client:\n{d}"))?;
            crucible_codegen::write(&out, &files)
                .map_err(|e| format!("cannot write {}: {e}", out.display()))?;
            println!("wrote {} files to {}", files.len(), out.display());
            Ok(())
        }
        Target::Swift {
            source,
            out,
            package_name,
            module_name,
            package_version,
            endpoint,
        } => {
            let service =
                lower_for_client(&source, audience, &crucible_codegen_swift::capabilities())?;
            let client = crucible_codegen::Client::Swift(crucible_codegen::SwiftOptions {
                metadata: Default::default(),
                package_name,
                module_name,
                package_version,
                endpoint,
            });
            let files = client
                .emit_for_audience(&service, audience)
                .map_err(|d| format!("cannot generate the Swift client:\n{d}"))?;
            crucible_codegen::write(&out, &files)
                .map_err(|e| format!("cannot write {}: {e}", out.display()))?;
            println!("wrote {} files to {}", files.len(), out.display());
            Ok(())
        }
        Target::Csharp {
            source,
            out,
            namespace,
            package_id,
            package_version,
            endpoint,
        } => {
            let service =
                lower_for_client(&source, audience, &crucible_codegen_csharp::capabilities())?;
            let client = crucible_codegen::Client::Csharp(crucible_codegen::CsharpOptions {
                metadata: Default::default(),
                namespace,
                package_id,
                package_version,
                endpoint,
            });
            let files = client
                .emit_for_audience(&service, audience)
                .map_err(|d| format!("cannot generate the C# client:\n{d}"))?;
            crucible_codegen::write(&out, &files)
                .map_err(|e| format!("cannot write {}: {e}", out.display()))?;
            println!("wrote {} files to {}", files.len(), out.display());
            Ok(())
        }
        Target::Kotlin {
            source,
            out,
            group_id,
            artifact_id,
            package_name,
            package_version,
            endpoint,
        } => {
            let service =
                lower_for_client(&source, audience, &crucible_codegen_kotlin::capabilities())?;
            let client = crucible_codegen::Client::Kotlin(crucible_codegen::KotlinOptions {
                metadata: Default::default(),
                group_id,
                artifact_id,
                package_name,
                package_version,
                endpoint,
            });
            let files = client
                .emit_for_audience(&service, audience)
                .map_err(|d| format!("cannot generate the Kotlin client:\n{d}"))?;
            crucible_codegen::write(&out, &files)
                .map_err(|e| format!("cannot write {}: {e}", out.display()))?;
            println!("wrote {} files to {}", files.len(), out.display());
            Ok(())
        }
        Target::Java {
            source,
            out,
            group_id,
            artifact_id,
            package_name,
            package_version,
            endpoint,
        } => {
            let service =
                lower_for_client(&source, audience, &crucible_codegen_java::capabilities())?;
            let client = crucible_codegen::Client::Java(crucible_codegen::JavaOptions {
                metadata: Default::default(),
                group_id,
                artifact_id,
                package_name,
                package_version,
                endpoint,
            });
            let files = client
                .emit_for_audience(&service, audience)
                .map_err(|d| format!("cannot generate the Java client:\n{d}"))?;
            crucible_codegen::write(&out, &files)
                .map_err(|e| format!("cannot write {}: {e}", out.display()))?;
            println!("wrote {} files to {}", files.len(), out.display());
            Ok(())
        }
        Target::Go {
            source,
            out,
            module_path,
            package_name,
            endpoint,
        } => {
            let service =
                lower_for_client(&source, audience, &crucible_codegen_go::capabilities())?;
            let client = crucible_codegen::Client::Go(crucible_codegen::GoOptions {
                metadata: Default::default(),
                module_path,
                package_name,
                endpoint,
            });
            let files = client
                .emit_for_audience(&service, audience)
                .map_err(|d| format!("cannot generate the Go client:\n{d}"))?;
            crucible_codegen::write(&out, &files)
                .map_err(|e| format!("cannot write {}: {e}", out.display()))?;
            println!("wrote {} files to {}", files.len(), out.display());
            Ok(())
        }
        Target::Python {
            source,
            out,
            package_name,
            module_name,
            package_version,
            endpoint,
        } => {
            let service =
                lower_for_client(&source, audience, &crucible_codegen_python::capabilities())?;
            let client = crucible_codegen::Client::Python(crucible_codegen::PythonOptions {
                content_sha256: false,
                metadata: Default::default(),
                package_name,
                module_name,
                package_version,
                endpoint,
            });
            let files = client
                .emit_for_audience(&service, audience)
                .map_err(|d| format!("cannot generate the Python client:\n{d}"))?;
            crucible_codegen::write(&out, &files)
                .map_err(|e| format!("cannot write {}: {e}", out.display()))?;
            println!("wrote {} files to {}", files.len(), out.display());
            Ok(())
        }
        Target::Rust {
            source,
            out,
            client,
            package_name,
            package_version,
            runtime_path,
            validation_error,
            internal_error,
            unknown_operation_error,
            strict_inputs,
            metadata,
        } => {
            if !client && !metadata.is_empty() {
                return Err("package metadata describes a client package: add --client".into());
            }
            let capabilities = if client {
                crucible_codegen_rust::client_capabilities()
            } else {
                crucible_codegen_rust::capabilities()
            };
            let service = if client {
                lower_for_client(&source, audience, &capabilities)?
            } else {
                lower_with_capabilities(&source, &capabilities)?
            };
            if client {
                let mut options = crucible_codegen::RustOptions {
                    package_name,
                    metadata: metadata.read()?,
                    ..Default::default()
                };
                if let Some(version) = package_version {
                    options.package_version = version;
                }
                if let Some(path) = runtime_path {
                    options.runtime = crucible_codegen::RuntimeDependency::Path(
                        path.canonicalize()
                            .map_err(|e| format!("cannot locate {}: {e}", path.display()))?,
                    );
                }
                let files = crucible_codegen::Client::Rust(options)
                    .emit_for_audience(&service, audience)
                    .map_err(|d| format!("cannot generate the Rust SDK:\n{d}"))?;
                crucible_codegen::write(&out, &files)
                    .map_err(|e| format!("cannot write {}: {e}", out.display()))?;
                println!("wrote {} files to {}", files.len(), out.display());
                return Ok(());
            }
            let options = crucible_codegen_rust::Options {
                validation_error,
                internal_error,
                unknown_operation_error,
                strict_inputs,
                ..Default::default()
            };
            let code = crucible_codegen_rust::generate(&service, &options)
                .map_err(|diagnostics| format!("cannot generate the Rust code:\n{diagnostics}"))?;
            std::fs::write(&out, code)
                .map_err(|error| format!("cannot write {}: {error}", out.display()))?;
            println!("wrote {}", out.display());
            Ok(())
        }
        Target::Ts {
            source,
            out,
            package_name,
            package_version,
            client_name,
            endpoint,
            middleware,
            package_json,
            metadata,
            npm_registry,
            npm_access,
        } => {
            let service =
                lower_for_client(&source, audience, &crucible_codegen_ts::capabilities())?;
            let package_json = package_json
                .map(|path| {
                    let text = std::fs::read_to_string(&path)
                        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
                    serde_json::from_str(&text)
                        .map_err(|error| format!("{} is not JSON: {error}", path.display()))
                })
                .transpose()?;
            let options = crucible_codegen::TsOptions {
                package_name,
                package_version,
                client_name,
                endpoint,
                middleware: middleware
                    .into_iter()
                    .map(|m| match m {
                        MiddlewareArg::ContentSha256 => {
                            crucible_codegen_ts::Middleware::ContentSha256
                        }
                    })
                    .collect(),
                package_json,
                metadata: {
                    let mut metadata = metadata.read()?;
                    metadata.registry = npm_registry
                        .map(|url| crucible_codegen::Registry::npm(url, npm_access.as_deref()));
                    metadata
                },
            };
            let files = crucible_codegen::Client::Ts(options)
                .emit_for_audience(&service, audience)
                .map_err(|diagnostics| {
                    format!(
                        "cannot generate the TypeScript client:
{diagnostics}"
                    )
                })?;
            crucible_codegen::write(&out, &files)
                .map_err(|error| format!("cannot write {}: {error}", out.display()))?;
            println!("wrote {} files to {}", files.len(), out.display());
            Ok(())
        }
    }
}

fn read_config<T: serde::de::DeserializeOwned>(path: &std::path::Path) -> Result<T, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    serde_json::from_str(&text)
        .map_err(|e| format!("invalid configuration {}: {e}", path.display()))
}

/// What `generate` writes for every supported release of `full`, each
/// from that release's line. Every release is tried, and the failures are
/// reported together, each under its release, so one run lists them all.
fn each_release(
    full: &crucible_ir::ir::Service,
    generate: impl FnMut(&str, &crucible_ir::ir::Service) -> Result<Vec<crucible_codegen::File>, String>,
) -> Result<Vec<crucible_codegen::File>, String> {
    let releases = crucible_ir::versions::releases(full);
    collect_releases(&releases, full, generate, |full, release| {
        crucible_ir::versions::line(full, release).map_err(|diagnostics| diagnostics.to_string())
    })
}

/// [`each_release`] over `releases`, with `line` giving each one's model.
fn collect_releases<M, T>(
    releases: &[&str],
    full: &M,
    mut generate: impl FnMut(&str, &M) -> Result<Vec<T>, String>,
    line: impl Fn(&M, &str) -> Result<M, String>,
) -> Result<Vec<T>, String> {
    let mut files = Vec::new();
    let mut errors = Vec::new();
    for release in releases {
        match line(full, release).and_then(|line| generate(release, &line)) {
            Ok(written) => files.extend(written),
            Err(error) => errors.push(format!("release {release}:\n{error}")),
        }
    }
    if errors.is_empty() {
        Ok(files)
    } else {
        Err(errors.join("\n"))
    }
}

#[cfg(test)]
mod release_tests {
    use super::collect_releases;

    /// A release that fails does not hide the next one's failure: every
    /// release is tried, and each failure is reported under its release.
    #[test]
    fn every_releases_failure_is_reported_in_one_run() {
        let releases = ["v1", "v2", "v3"];
        // The model is a word; release v2's line is a model that generates.
        let failed = collect_releases(
            &releases,
            &"broken".to_owned(),
            |release, model: &String| {
                if model == "broken" {
                    Err(format!("{release} cannot be written"))
                } else {
                    Ok(vec![release.to_owned()])
                }
            },
            |model, release| {
                Ok(if release == "v2" {
                    "fine".to_owned()
                } else {
                    model.clone()
                })
            },
        )
        .unwrap_err();
        assert_eq!(
            failed,
            "release v1:\nv1 cannot be written\nrelease v3:\nv3 cannot be written"
        );
        // A release whose line cannot be made is a failure of that release.
        let failed = collect_releases(
            &releases,
            &"model".to_owned(),
            |release, _: &String| Ok(vec![release.to_owned()]),
            |model, release| {
                if release == "v1" {
                    Err("no such line".to_owned())
                } else {
                    Ok(model.clone())
                }
            },
        )
        .unwrap_err();
        assert_eq!(failed, "release v1:\nno such line");
        // Without a failure, every release's files, oldest first.
        let written = collect_releases(
            &releases,
            &"model".to_owned(),
            |release, _: &String| Ok(vec![release.to_owned()]),
            |model, _| Ok(model.clone()),
        )
        .unwrap();
        assert_eq!(written, ["v1", "v2", "v3"]);
    }
}
