//! `crucible sdk`: the SDKs a service declares in `crucible-sdk.toml`
//! (docs/sdk-packaging.md). `config` prints their effective configuration
//! and `generate` writes the development exports; `plan`, `build`, `verify`
//! and `publish` release them (see the `release` and `publish` modules).
//! Every command that reads the SDK file runs only at the Crucible revision
//! the service's `Cargo.lock` pins; `verify` and `publish` read only the
//! release directory.

mod lockfile;
mod publish;
mod release;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use clap::{Args, Subcommand};
use crucible_codegen::sdk::{self, SdkFile};

#[derive(Args)]
pub(crate) struct SdkArgs {
    /// The SDK file. Defaults to crucible-sdk.toml in this directory or its
    /// nearest parent.
    #[arg(long, global = true)]
    file: Option<PathBuf>,
    #[command(subcommand)]
    command: SdkCommand,
}

#[derive(Subcommand)]
enum SdkCommand {
    /// Print each declared SDK's effective configuration.
    Config {
        /// Only this SDK; repeat for more. Defaults to every declared SDK.
        #[arg(long = "sdk", value_name = "NAME")]
        sdks: Vec<String>,
        /// Print JSON: the configuration and its digest per SDK.
        #[arg(long)]
        json: bool,
    },
    /// Print the crucible.sdks/1 document: each declared SDK's client,
    /// package, methods, paginators and models as its generator names
    /// them, with its endpoint and default middleware. The environment is
    /// not read: an `endpoint = { env = ".." }` is named, with a null value.
    Describe {
        /// Only this SDK; repeat for more. Defaults to every declared SDK.
        #[arg(long = "sdk", value_name = "NAME")]
        sdks: Vec<String>,
        /// Write the document to this file instead of printing it.
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
    },
    /// Write each declared SDK to its `out`, at the development version.
    Generate {
        /// Only this SDK; repeat for more. Defaults to every declared SDK.
        #[arg(long = "sdk", value_name = "NAME")]
        sdks: Vec<String>,
    },
    /// Print each SDK's last release, change, next version and why, read
    /// from its channel. Writes nothing.
    Plan {
        #[command(flatten)]
        plan: release::PlanArgs,
        /// Print the plan as JSON, as `build` records it in plan.json.
        #[arg(long)]
        json: bool,
    },
    /// Build what the plan chose into a fresh directory, run each SDK's
    /// consumer tests against it, and record plan.json and release.json.
    Build {
        #[command(flatten)]
        plan: release::PlanArgs,
        /// The release directory, which must be new or empty.
        #[arg(long, value_name = "DIR")]
        out: PathBuf,
        /// Build even though an input (the model, the SDK file, a README or
        /// license file) is untracked or modified; provenance records it.
        #[arg(long)]
        allow_dirty: bool,
    },
    /// Re-hash every artifact in a release directory against release.json.
    Verify {
        /// The release directory `build` wrote.
        release: PathBuf,
    },
    /// Publish a built release: print what would be uploaded, or upload it
    /// with --execute. Resumes a partial publish; stops if a channel moved.
    Publish {
        /// The release directory `build` wrote.
        release: PathBuf,
        /// Only this SDK; repeat for more. Defaults to every released SDK.
        #[arg(long = "sdk", value_name = "NAME")]
        sdks: Vec<String>,
        /// Upload. Without it, publish only says what it would do.
        #[arg(long)]
        execute: bool,
    },
}

pub(crate) fn run(args: SdkArgs) -> Result<(), String> {
    let file = match &args.command {
        SdkCommand::Verify { release } => return publish::verify(release),
        SdkCommand::Publish {
            release,
            sdks,
            execute,
        } => return publish::publish(release, sdks, *execute),
        SdkCommand::Config { sdks, .. } | SdkCommand::Generate { sdks } => {
            sdk_file(args.file, sdks)?
        }
        SdkCommand::Describe { sdks, .. } => described_sdk_file(args.file, sdks)?,
        SdkCommand::Plan { plan, .. } | SdkCommand::Build { plan, .. } => {
            sdk_file(args.file, &plan.sdks)?
        }
    };
    match args.command {
        SdkCommand::Config { sdks, json } => config(&file, &sdks, json),
        SdkCommand::Generate { sdks } => generate(&file, &sdks),
        SdkCommand::Describe { sdks, out } => describe(&file, &sdks, out.as_deref()),
        SdkCommand::Plan { plan, json } => release::plan(&file, &plan, json),
        SdkCommand::Build {
            plan,
            out,
            allow_dirty,
        } => release::build(&file, &plan, &out, allow_dirty),
        SdkCommand::Verify { .. } | SdkCommand::Publish { .. } => unreachable!("handled above"),
    }
}

/// The SDK file, found and checked, at the pinned Crucible revision, with
/// the environment read for the selected SDKs (`names`, or all) only.
fn sdk_file(file: Option<PathBuf>, names: &[String]) -> Result<SdkFile, String> {
    let path = sdk_path(file)?;
    // The whole file is checked; only the selected SDKs' environment is read.
    let mut file = sdk::load(&path).map_err(|errors| errors.to_string())?;
    let (selected, _) = file.selection(names)?;
    // The reference names an endpoint's variable and never reads it, so
    // `docs` alone reads no environment.
    let selected: Vec<String> = selected.iter().map(|sdk| sdk.name.clone()).collect();
    if names.is_empty() || !selected.is_empty() {
        file.resolve_endpoints(&selected, |name| std::env::var(name).ok())
            .map_err(|errors| errors.to_string())?;
    }
    Ok(file)
}

/// [`sdk_file`] for a description, which never reads the environment: it
/// names an endpoint's variable instead.
fn described_sdk_file(file: Option<PathBuf>, names: &[String]) -> Result<SdkFile, String> {
    let path = sdk_path(file)?;
    let file = sdk::load(&path).map_err(|errors| errors.to_string())?;
    file.select(names)?;
    Ok(file)
}

/// The SDK file's path, checked to be at the Crucible revision the
/// service pins.
fn sdk_path(file: Option<PathBuf>) -> Result<PathBuf, String> {
    let path = match file {
        Some(path) => path,
        None => {
            let here = std::env::current_dir().map_err(|error| error.to_string())?;
            sdk::find(&here).ok_or_else(|| {
                format!(
                    "no {} in {} or its parents up to the repository root; --file names one",
                    sdk::FILE_NAME,
                    here.display()
                )
            })?
        }
    };
    let path = std::path::absolute(&path).map_err(|error| error.to_string())?;
    if !path.is_file() {
        return Err(format!("{} does not exist", path.display()));
    }
    let root = path.parent().unwrap_or(Path::new("."));
    // A checkout with uncommitted changes has no verified revision.
    if sdk::check_revision(root, crucible_revision::verified_revision())?.is_none() {
        eprintln!(
            "warning: no Cargo.lock in {} or its parents up to the repository root, so the Crucible revision is not checked",
            root.display()
        );
    }
    Ok(path)
}

fn config(file: &SdkFile, names: &[String], json: bool) -> Result<(), String> {
    let (selected, docs) = file.selection(names)?;
    if json {
        let mut value = file.to_json();
        if !names.is_empty() {
            let sdks = value["sdks"]
                .as_object_mut()
                .expect("the configuration lists its SDKs");
            sdks.retain(|name, _| selected.iter().any(|sdk| sdk.name == *name));
            if docs.is_none() {
                value["docs"] = serde_json::Value::Null;
            }
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&value).expect("JSON serializes")
        );
        return Ok(());
    }
    println!("{}", file.path.display());
    println!("  model {}", file.model);
    if let Some(service) = &file.service {
        println!("  service {service}");
    }
    for sdk in selected {
        let effective = sdk.effective(file);
        println!();
        println!("[sdk.{}] {}", sdk.name, sdk.language.display());
        // Every effective key, the channel's flattened to `channel.<key>`.
        let mut rows: BTreeMap<String, String> = BTreeMap::new();
        let text = |value: &serde_json::Value| match value {
            serde_json::Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        for (key, value) in effective.as_object().expect("an object") {
            match key.as_str() {
                "name" | "language" | "model" | "service" => {}
                "channel" => {
                    for (field, value) in value.as_object().expect("a channel is a table") {
                        rows.insert(format!("channel.{field}"), text(value));
                    }
                }
                _ => {
                    rows.insert(key.clone(), text(value));
                }
            }
        }
        rows.insert("config_sha256".into(), sdk.config_sha256(file));
        let width = rows.keys().map(|key| key.len()).max().unwrap_or(0);
        for (key, value) in rows {
            println!("  {key:width$}  {value}");
        }
    }
    if let Some(docs) = docs {
        println!();
        println!("[docs] API reference");
        let mut rows: BTreeMap<String, String> = BTreeMap::new();
        for (key, value) in docs.effective(file).as_object().expect("an object") {
            let text = match value {
                serde_json::Value::String(text) => text.clone(),
                serde_json::Value::Null => continue,
                other => other.to_string(),
            };
            if !matches!(key.as_str(), "model" | "service") {
                rows.insert(key.clone(), text);
            }
        }
        rows.insert("config_sha256".into(), docs.config_sha256(file));
        let width = rows.keys().map(|key| key.len()).max().unwrap_or(0);
        for (key, value) in rows {
            println!("  {key:width$}  {value}");
        }
    }
    Ok(())
}

/// The file's model, lowered once with every capability; each SDK then
/// sees its audience and checks its own language's capabilities.
fn lower(file: &SdkFile) -> Result<crucible_ir::ir::Service, String> {
    let source = crate::Source {
        model: file.join(&file.model),
        service: file
            .service
            .as_ref()
            .map(|id| id.parse().expect("the resolver checked the service ID")),
        // Each SDK selects its own release from the current model.
        api_version: None,
    };
    let all = crucible_ir::Capabilities::new(crucible_ir::Feature::ALL.iter().copied());
    crate::lower_with_capabilities(&source, &all)
}

fn describe(file: &SdkFile, names: &[String], out: Option<&Path>) -> Result<(), String> {
    let selected = file.select(names)?;
    let full = lower(file)?;
    let document = crucible_codegen::sdks::document(file, &full, &selected)?;
    let text = crucible_codegen::sdks::render(&document);
    match out {
        Some(out) => {
            if let Some(parent) = out.parent().filter(|parent| !parent.as_os_str().is_empty()) {
                std::fs::create_dir_all(parent)
                    .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
            }
            std::fs::write(out, text)
                .map_err(|error| format!("cannot write {}: {error}", out.display()))
        }
        None => {
            print!("{text}");
            Ok(())
        }
    }
}

fn generate(file: &SdkFile, names: &[String]) -> Result<(), String> {
    let (selected, docs) = file.selection(names)?;
    let full = lower(file)?;
    for sdk in selected {
        if !sdk.takes_metadata() && has_common_keys(sdk) {
            eprintln!(
                "warning: sdk.{}: {} packages take `description`, `license`, `license_file`, `authors` and `keywords` in a later release; they are recorded in its configuration only",
                sdk.name,
                sdk.language.display()
            );
        }
        let client = sdk.client(file, None)?;
        let stamp = crucible_codegen::provenance::Stamp {
            config_sha256: Some(sdk.config_sha256(file)),
            provenance: sdk.metadata.provenance,
            ..Default::default()
        };
        let files = client
            .emit_with_provenance(&*sdk.model(&full)?, sdk.audience, &stamp)
            .map_err(|diagnostics| format!("cannot generate sdk.{}:\n{diagnostics}", sdk.name))?;
        // Writing an earlier SDK may have created a directory this one's
        // `out` aliases (an 8.3 name, a link): checked again right before.
        file.check_outs()?;
        let out = file.join(&sdk.out);
        crucible_codegen::write(&out, &files).map_err(|error| {
            format!(
                "cannot write {}: {error}{}",
                out.display(),
                release::pre_crucible_hint(&error.to_string(), &sdk.out)
            )
        })?;
        println!(
            "sdk.{}: wrote {} files to {}",
            sdk.name,
            files.len(),
            sdk.out
        );
    }
    if let Some(docs) = docs {
        // A development export names no SDK release: versions are a
        // release's to choose.
        let stamp = crucible_codegen::provenance::Stamp {
            config_sha256: Some(docs.config_sha256(file)),
            ..Default::default()
        };
        let files = sdk::docs_package(
            file,
            docs,
            &full,
            None,
            &crucible_codegen::sdks::Versions::new(),
            &stamp,
        )?;
        file.check_outs()?;
        let out = file.join(&docs.out);
        crucible_codegen::write(&out, &files)
            .map_err(|error| format!("cannot write {}: {error}", out.display()))?;
        println!("docs: wrote {} files to {}", files.len(), docs.out);
    }
    Ok(())
}

/// Whether the SDK sets a common key beyond `private` and `provenance`,
/// which every language honors through its channel rules.
fn has_common_keys(sdk: &sdk::Sdk) -> bool {
    let metadata = &sdk.metadata;
    // Every language takes the README, AGENTS.md, URLs and `private`, for
    // its generated README and AGENTS.md; only these wait for its manifest.
    metadata.description.is_some()
        || metadata.license.is_some()
        || metadata.license_file.is_some()
        || !metadata.authors.is_empty()
        || !metadata.keywords.is_empty()
}
