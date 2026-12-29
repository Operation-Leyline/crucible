use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crucible_codegen::File;
use crucible_codegen::provenance::{self, files_digest, sdk_files_digest};
use crucible_codegen::sdk::{self, Docs, Language, Sdk, SdkFile};
use crucible_codegen::sdks::Versions;
use crucible_ir::ir::Service;
use crucible_sdk_release::archive::write_tree_archive;
use crucible_sdk_release::record::{ArtifactRecord, RELEASE_FILE, SdkPlan};
use crucible_sdk_release::{CargoChannelConfig, ChannelConfig};

use super::{TYPESCRIPT, emit, emit_docs, program, shown};
use crate::sdk::lockfile::Reconciled;

/// Native build and dependency directories, and lockfiles, which a
/// consumer's build leaves in `out` and no release ships.
const NATIVE: &[&str] = &[
    "target",
    "node_modules",
    "dist",
    ".build",
    ".git",
    "Cargo.lock",
    "package-lock.json",
    "npm-shrinkwrap.json",
    "yarn.lock",
    "pnpm-lock.yaml",
];

/// Refuses a file in `out` the release does not own: the consumer tests
/// would build it, but the release would not ship it.
pub(super) fn only_release_files(label: &str, declared: &str, out: &Path) -> Result<(), String> {
    let manifest = fs::read_to_string(out.join(".crucible"))
        .map_err(|error| format!("{label}: cannot read {declared}/.crucible: {error}"))?;
    let owned: BTreeSet<String> = serde_json::from_str(&manifest)
        .map_err(|error| format!("{label}: {declared}/.crucible: {error}"))?;
    let mut stray = Vec::new();
    let mut pending = vec![(out.to_owned(), String::new())];
    while let Some((dir, prefix)) = pending.pop() {
        let entries =
            fs::read_dir(&dir).map_err(|error| format!("cannot read {}: {error}", shown(&dir)))?;
        for entry in entries {
            let entry = entry.map_err(|error| error.to_string())?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let relative = format!("{prefix}{name}");
            if prefix.is_empty() && (name == ".crucible" || NATIVE.contains(&name.as_str())) {
                continue;
            }
            let kind = entry.file_type().map_err(|error| error.to_string())?;
            if kind.is_dir() {
                pending.push((entry.path(), format!("{relative}/")));
            } else if !owned.contains(&relative) {
                stray.push(relative);
            }
        }
    }
    if stray.is_empty() {
        return Ok(());
    }
    stray.sort();
    Err(format!(
        "{label}: {declared} holds files the release does not ship, which its tests would build: {}; remove them",
        stray.join(", ")
    ))
}

/// Generates the reference at its version into `<out>/docs/package` with
/// its source stamped, and packs it. There is nothing to compile.
pub(super) fn package_docs(
    file: &SdkFile,
    docs: &Docs,
    plan: &mut SdkPlan,
    full: &Service,
    versions: &Versions,
    out: &Path,
    allow_dirty: bool,
) -> Result<Vec<File>, String> {
    let source = sdk::docs_source(file, allow_dirty)?;
    plan.source_commit = Some(source.commit.clone());
    plan.source_repository.clone_from(&source.repository);
    plan.source_dirty = source.dirty;
    let files = emit_docs(
        file,
        docs,
        full,
        plan.version.as_deref(),
        versions,
        Some(source),
    )?;
    plan.content_digest = Some(files_digest(&files).map_err(|error| format!("docs: {error}"))?);
    let dir = out.join(Docs::NAME);
    let package = dir.join("package");
    crucible_codegen::write(&package, &files)
        .map_err(|error| format!("cannot write {}: {error}", shown(&package)))?;
    let artifact = npm_pack(&package, &dir, &mut plan.tools, false)?;
    let record = ArtifactRecord::of(out, &artifact)
        .map_err(|error| format!("cannot hash {}: {error}", shown(&artifact)))?;
    println!(
        "docs: built {} at {}",
        record.path,
        plan.version.as_deref().unwrap_or("no version")
    );
    plan.artifact = Some(record);
    Ok(files)
}

/// Generates the SDK at its version into `<out>/<name>/package` with its
/// source stamped, and packages it. Returns the files, which `build` also
/// writes to the SDK's `out`.
pub(super) fn package(
    file: &SdkFile,
    sdk: &Sdk,
    plan: &mut SdkPlan,
    full: &Service,
    out: &Path,
    allow_dirty: bool,
) -> Result<Vec<File>, String> {
    let source = sdk::source(file, sdk, allow_dirty)?;
    plan.source_commit = Some(source.commit.clone());
    plan.source_repository.clone_from(&source.repository);
    plan.source_dirty = source.dirty;
    let mut files = emit(file, sdk, full, plan.version.as_deref(), Some(source))?;
    provenance::record_release_changes(&mut files)
        .map_err(|error| format!("sdk.{}: {error}", sdk.name))?;
    plan.content_digest = Some(
        sdk_files_digest(sdk.language, &files)
            .map_err(|error| format!("sdk.{}: {error}", sdk.name))?,
    );
    if plan.package.is_none() {
        // The name the generator chose, for commits and messages.
        plan.package = cargo_package_name(&files);
    }
    let dir = out.join(&sdk.name);
    let package = dir.join("package");
    crucible_codegen::write(&package, &files)
        .map_err(|error| format!("cannot write {}: {error}", shown(&package)))?;
    let artifact = match (&plan.channel, sdk.language) {
        (Some(ChannelConfig::Npm(_)), _) | (None, Language::Ts) => {
            npm_pack(&package, &dir, &mut plan.tools, true)?
        }
        (Some(ChannelConfig::Pypi(_)) | None, Language::Python) => {
            let dist = dir.join("dist");
            let files = python_pack(&package, &dist, &mut plan.tools)?;
            plan.distributions = files
                .iter()
                .map(|file| {
                    ArtifactRecord::of(out, file)
                        .map_err(|error| format!("cannot hash {}: {error}", shown(file)))
                })
                .collect::<Result<_, _>>()?;
            let archive = dir.join("distributions.tar");
            write_tree_archive(&dist, &archive)
                .map_err(|error| format!("cannot archive {}: {error}", shown(&archive)))?;
            archive
        }
        (Some(ChannelConfig::Cargo(config)), _) => {
            let tree = dir.join("package.tar");
            write_tree_archive(&package, &tree)
                .map_err(|error| format!("cannot archive {}: {error}", shown(&package)))?;
            let artifact = cargo_pack(
                config,
                plan.version.as_deref().expect("built version"),
                &tree,
                &dir,
                &mut plan.tools,
            )?;
            plan.source_tree = Some(
                ArtifactRecord::of(out, &tree)
                    .map_err(|error| format!("cannot hash {}: {error}", shown(&tree)))?,
            );
            artifact
        }
        // A git channel publishes the package tree itself.
        _ => {
            let archive = dir.join("package.tar");
            write_tree_archive(&package, &archive)
                .map_err(|error| format!("cannot archive {}: {error}", shown(&package)))?;
            archive
        }
    };
    let record = ArtifactRecord::of(out, &artifact)
        .map_err(|error| format!("cannot hash {}: {error}", shown(&artifact)))?;
    println!(
        "sdk.{}: built {} at {}",
        sdk.name,
        record.path,
        plan.version.as_deref().unwrap_or("no version")
    );
    plan.artifact = Some(record);
    Ok(files)
}

/// Package outside the service repository so Cargo adds no checkout metadata.
fn cargo_pack(
    config: &CargoChannelConfig,
    version: &str,
    tree: &Path,
    dir: &Path,
    tools: &mut BTreeMap<String, String>,
) -> Result<PathBuf, String> {
    let channel =
        crucible_sdk_release::CargoChannel::new(config).map_err(|error| error.to_string())?;
    let artifact = dir.join(format!("{}-{version}.crate", config.package));
    let cargo_version = channel
        .package_tree(tree, version, &artifact)
        .map_err(|error| error.to_string())?;
    tools.insert("cargo".into(), cargo_version);
    Ok(artifact)
}

/// Build the sdist first and let build construct the wheel from it.
fn python_pack(
    package: &Path,
    dist: &Path,
    tools: &mut BTreeMap<String, String>,
) -> Result<Vec<PathBuf>, String> {
    let python = program("python3");
    let run = |args: &[&str]| -> Result<String, String> {
        let result = Command::new(&python)
            .current_dir(package)
            .args(args)
            .output()
            .map_err(|error| format!("cannot run python3: {error}"))?;
        if !result.status.success() {
            return Err(format!(
                "python3 {} failed in {}:\n{}{}",
                args.join(" "),
                shown(package),
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            ));
        }
        Ok(String::from_utf8_lossy(&result.stdout).trim().to_owned())
    };
    tools.insert("python".into(), run(&["--version"])?);
    tools.insert("build".into(), run(&["-m", "build", "--version"])?);
    run(&["-m", "build", "--outdir", &dist.to_string_lossy()])?;
    let mut files = fs::read_dir(dist)
        .and_then(|entries| {
            entries
                .map(|entry| entry.map(|entry| entry.path()))
                .collect::<Result<Vec<_>, _>>()
        })
        .map_err(|error| format!("cannot list {}: {error}", shown(dist)))?;
    files.sort();
    if files.len() != 2
        || files
            .iter()
            .filter(|file| file.to_string_lossy().ends_with(".whl"))
            .count()
            != 1
        || files
            .iter()
            .filter(|file| file.to_string_lossy().ends_with(".tar.gz"))
            .count()
            != 1
    {
        return Err(format!("expected a wheel and sdist in {}", shown(dist)));
    }
    Ok(files)
}

/// `npm install --ignore-scripts` with the pinned compiler, `npm run
/// build`, `npm pack --ignore-scripts`. The compiler is the package's only
/// dependency and is installed exactly, so no lockfile is written. The
/// installed `node_modules` is removed afterwards: the release directory
/// is uploaded between jobs. Without `compile` (the reference, which is
/// data) the package is packed as it is generated.
fn npm_pack(
    package: &Path,
    dir: &Path,
    tools: &mut BTreeMap<String, String>,
    compile: bool,
) -> Result<PathBuf, String> {
    let npm = program("npm");
    let run = |program: &Path, args: &[&str]| -> Result<String, String> {
        let output = Command::new(program)
            .args(args)
            .current_dir(package)
            .output()
            .map_err(|error| format!("cannot run {}: {error}", shown(program)))?;
        if !output.status.success() {
            return Err(format!(
                "`{} {}` failed in {}:\n{}{}",
                shown(program),
                args.join(" "),
                shown(package),
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    };
    tools.insert("node".into(), run(&program("node"), &["--version"])?);
    tools.insert("npm".into(), run(&npm, &["--version"])?);
    if compile {
        npm_compile(package, &npm, &run, tools)?;
    }
    let packed = run(
        &npm,
        &[
            "pack",
            "--ignore-scripts",
            "--json",
            "--pack-destination",
            &dir.to_string_lossy(),
        ],
    )?;
    let listing: serde_json::Value = serde_json::from_str(&packed)
        .map_err(|error| format!("npm pack printed no JSON: {error}"))?;
    let name = listing[0]["filename"]
        .as_str()
        .ok_or("npm pack named no file")?
        // npm 7-8 printed the scoped name with its `@` and `/`.
        .trim_start_matches('@')
        .replace('/', "-");
    let modules = package.join("node_modules");
    if modules.exists() {
        fs::remove_dir_all(&modules)
            .map_err(|error| format!("cannot remove {}: {error}", shown(&modules)))?;
    }
    Ok(dir.join(name))
}

/// Runs a program with arguments in the package directory, returning its
/// trimmed standard output.
type Run<'a> = dyn Fn(&Path, &[&str]) -> Result<String, String> + 'a;

/// Installs the pinned TypeScript compiler and builds the package.
fn npm_compile(
    package: &Path,
    npm: &Path,
    run: &Run<'_>,
    tools: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    run(
        npm,
        &[
            "install",
            "--ignore-scripts",
            "--no-audit",
            "--no-fund",
            "--no-save",
            &format!("typescript@{TYPESCRIPT}"),
        ],
    )?;
    // The compiler that ran, not the one asked for.
    let installed = fs::read_to_string(package.join("node_modules/typescript/package.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|manifest| manifest["version"].as_str().map(str::to_owned))
        .ok_or("npm installed no TypeScript compiler")?;
    if installed != TYPESCRIPT {
        return Err(format!(
            "npm installed TypeScript {installed}, not the pinned {TYPESCRIPT}"
        ));
    }
    tools.insert("typescript".into(), installed);
    run(npm, &["run", "build"])?;
    Ok(())
}

/// Runs the SDK's consumer tests against the release, with its lockfiles
/// reconciled for the run and restored after it.
pub(super) fn test(
    file: &SdkFile,
    sdk: &Sdk,
    plan: &SdkPlan,
    files: &[File],
    out: &Path,
) -> Result<(), String> {
    if sdk.test.is_empty() {
        return Ok(());
    }
    let version = plan.version.clone().unwrap_or_default();
    let lockfiles: Vec<PathBuf> = sdk.lockfiles.iter().map(|path| file.join(path)).collect();
    let reconciled = if lockfiles.is_empty() {
        None
    } else {
        let package = cargo_package_name(files)
            .or_else(|| sdk.options.package.clone())
            .ok_or_else(|| format!("sdk.{}: no package name to reconcile", sdk.name))?;
        let reconciled = Reconciled::apply(&lockfiles, &package, &version)
            .map_err(|error| format!("sdk.{}: {error}", sdk.name))?;
        for lockfile in &sdk.lockfiles {
            println!("sdk.{}: {lockfile} locks {version} for the tests", sdk.name);
        }
        Some(reconciled)
    };
    let result = run_tests(file, sdk, plan, out);
    // Restored whether the tests passed or not; a restore that fails is an
    // error, never a release.
    let restored = reconciled.map_or(Ok(()), Reconciled::restore);
    result?;
    restored.map_err(|error| format!("sdk.{}: {error}", sdk.name))
}

fn run_tests(file: &SdkFile, sdk: &Sdk, plan: &SdkPlan, out: &Path) -> Result<(), String> {
    let artifact = plan
        .distributions
        .iter()
        .find(|file| file.path.ends_with(".whl"))
        .or(plan.artifact.as_ref())
        .expect("built")
        .locate(out)
        .map_err(|error| error.to_string())?;
    let sdist = plan
        .distributions
        .iter()
        .find(|file| file.path.ends_with(".tar.gz"))
        .map(|file| file.locate(out).map_err(|error| error.to_string()))
        .transpose()?;
    if sdist.is_none() && sdk.test.iter().flatten().any(|arg| arg.contains("{sdist}")) {
        return Err(format!(
            "sdk.{}: test uses {{sdist}}, but this build has no source distribution",
            sdk.name
        ));
    }
    let package = out.join(&sdk.name).join("package");
    for command in &sdk.test {
        let argv: Vec<String> = command
            .iter()
            .map(|arg| {
                let arg = arg
                    .replace("{artifact}", &artifact.to_string_lossy())
                    .replace("{package}", &package.to_string_lossy());
                if let Some(path) = &sdist {
                    arg.replace("{sdist}", &path.to_string_lossy())
                } else {
                    arg
                }
            })
            .collect();
        let Some((name, args)) = argv.split_first() else {
            continue;
        };
        println!("sdk.{}: test: {}", sdk.name, argv.join(" "));
        let status = Command::new(program(name))
            .args(args)
            .current_dir(file.root())
            .status()
            .map_err(|error| format!("sdk.{}: cannot run {name}: {error}", sdk.name))?;
        if !status.success() {
            return Err(format!(
                "sdk.{}: test `{}` failed ({status}); {} is left for inspection, with no {RELEASE_FILE}",
                sdk.name,
                argv.join(" "),
                shown(out)
            ));
        }
    }
    Ok(())
}

/// The `[package] name` of a generated `Cargo.toml`.
fn cargo_package_name(files: &[File]) -> Option<String> {
    let manifest = files.iter().find(|file| file.path == "Cargo.toml")?;
    let table: toml::Table = manifest.contents.parse().ok()?;
    table
        .get("package")?
        .get("name")?
        .as_str()
        .map(str::to_owned)
}
