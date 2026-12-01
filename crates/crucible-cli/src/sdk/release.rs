//! `crucible sdk plan` and `crucible sdk build` (docs/sdk-packaging.md,
//! sections 3 and 5): read each SDK's channel, choose its version, and
//! build, test and record what the plan chose.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use clap::Args;
use crucible_codegen::File;
use crucible_codegen::provenance::{
    self, Source, Stamp, files_digest, generator_changes, sdk_files_digest,
};
use crucible_codegen::sdk::{self, Channel, Docs, Language, Sdk, SdkFile};
use crucible_codegen::sdks::Versions;
use crucible_ir::ir::Service;
use crucible_sdk_release::archive::{sha256_file, write_tree_archive};
use crucible_sdk_release::record::{
    ArtifactRecord, GeneratorRecord, LastSummary, PLAN_FILE, PlanRecord, RECORD_SCHEMA,
    RELEASE_FILE, ReleaseRecord, SdkPlan, SdkRelease, write_json,
};
use crucible_sdk_release::version::{Inputs, choose};
use crucible_sdk_release::{
    Bump, CargoChannelConfig, ChangeKind, ChannelConfig, GitChannelConfig, NpmAccess,
    NpmChannelConfig, PypiChannelConfig, Version,
};

use super::lockfile::Reconciled;

/// The TypeScript compiler a release build pins, whatever range the
/// package's `devDependencies` allow: `tsc` output varies by version.
pub(crate) const TYPESCRIPT: &str = "5.9.3";

/// What `plan` and `build` share.
#[derive(Args, Clone, Debug, Default)]
pub(crate) struct PlanArgs {
    /// Only this SDK; repeat for more. Defaults to every declared SDK.
    #[arg(long = "sdk", value_name = "NAME")]
    pub(crate) sdks: Vec<String>,
    /// Release this SDK for the first time, at its floor or 0.1.0: its
    /// channel lists no release. Needed because an empty channel looks the
    /// same as a private one read without credentials.
    #[arg(long = "first-release", value_name = "NAME")]
    pub(crate) first_release: Vec<String>,
    /// Raise this SDK's version at least this much: patch, minor or major.
    #[arg(long = "bump", value_name = "NAME=KIND")]
    pub(crate) bump: Vec<String>,
}

struct Options {
    sdks: Vec<String>,
    first_release: BTreeSet<String>,
    bump: BTreeMap<String, ChangeKind>,
}

impl PlanArgs {
    fn options(&self, file: &SdkFile) -> Result<Options, String> {
        let mut errors = Vec::new();
        let mut bump = BTreeMap::new();
        for text in &self.bump {
            match text.parse::<Bump>() {
                Ok(parsed) => {
                    bump.insert(parsed.sdk, parsed.kind);
                }
                Err(error) => errors.push(error),
            }
        }
        let first_release: BTreeSet<String> = self.first_release.iter().cloned().collect();
        for (flag, name) in first_release
            .iter()
            .map(|name| ("--first-release", name))
            .chain(bump.keys().map(|name| ("--bump", name)))
        {
            let selected = self.sdks.is_empty() || self.sdks.contains(name);
            if let (Docs::NAME, Some(docs)) = (name.as_str(), &file.docs) {
                if docs.channel.is_none() {
                    errors.push(format!(
                        "{flag} {name}: [docs] has no channel, so it is not versioned"
                    ));
                } else if !selected {
                    errors.push(format!("{flag} {name}: [docs] is not selected by --sdk"));
                }
                continue;
            }
            match file.sdks.get(name) {
                None => errors.push(format!(
                    "{flag} {name}: {} declares no SDK {name:?}",
                    file.path.display()
                )),
                Some(sdk) if sdk.channel.is_none() => errors.push(format!(
                    "{flag} {name}: sdk.{name} has no channel, so it is not versioned"
                )),
                Some(_) if !self.sdks.is_empty() && !self.sdks.contains(name) => {
                    errors.push(format!(
                        "{flag} {name}: sdk.{name} is not selected by --sdk"
                    ));
                }
                Some(_) => {}
            }
        }
        if errors.is_empty() {
            Ok(Options {
                sdks: self.sdks.clone(),
                first_release,
                bump,
            })
        } else {
            Err(errors.join("\n"))
        }
    }
}

/// The model, lowered once with every capability; each SDK projects its
/// audience from it.
fn lower(file: &SdkFile) -> Result<Service, String> {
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

/// The channel, as `crucible-sdk-release` opens it.
fn channel_config(sdk: &Sdk) -> Result<Option<ChannelConfig>, String> {
    Ok(match &sdk.channel {
        None => None,
        Some(Channel::Cargo { registry }) => {
            let mut config = CargoChannelConfig {
                registry: registry.clone(),
                package: sdk.options.package.clone().ok_or_else(|| {
                    format!("sdk.{}: a Cargo registry channel needs `package`", sdk.name)
                })?,
                index: None,
            };
            if !config.is_public() {
                let variable = config.index_variable();
                config.index = Some(std::env::var(&variable).map_err(|_| {
                    format!(
                        "sdk.{}: set {variable} to the registry's HTTPS sparse index",
                        sdk.name
                    )
                })?);
            }
            Some(ChannelConfig::Cargo(config))
        }
        Some(Channel::Pypi { url }) => Some(ChannelConfig::Pypi(PypiChannelConfig {
            repository: url.clone(),
            package: sdk
                .options
                .package
                .clone()
                .ok_or_else(|| format!("sdk.{}: a PyPI channel needs `package`", sdk.name))?,
        })),
        Some(Channel::Npm {
            url,
            access,
            dist_tag,
        }) => Some(ChannelConfig::Npm(NpmChannelConfig {
            registry: url.clone(),
            package: sdk
                .options
                .package
                .clone()
                .ok_or_else(|| format!("sdk.{}: an npm channel needs `package`", sdk.name))?,
            access: access
                .as_deref()
                .map(|access| {
                    NpmAccess::parse(access)
                        .ok_or_else(|| format!("sdk.{}: access {access:?}", sdk.name))
                })
                .transpose()?,
            dist_tag: dist_tag.clone(),
        })),
        Some(Channel::Git {
            url,
            branch,
            path,
            tag,
            adopt,
            ..
        }) => Some(ChannelConfig::Git(GitChannelConfig {
            url: url.clone(),
            branch: branch.clone(),
            path: path.clone(),
            tag: tag.clone(),
            adopt: adopt.clone(),
        })),
    })
}

/// The SDK's package files at `version`, stamped.
fn emit(
    file: &SdkFile,
    sdk: &Sdk,
    full: &Service,
    version: Option<&str>,
    source: Option<Source>,
) -> Result<Vec<File>, String> {
    let client = sdk.client(file, version)?;
    let service = crucible_ir::project(&*sdk.model(full)?, sdk.audience)
        .map_err(|diagnostics| format!("sdk.{}:\n{diagnostics}", sdk.name))?;
    let stamp = Stamp {
        config_sha256: Some(sdk.config_sha256(file)),
        source,
        provenance: sdk.metadata.provenance,
    };
    client
        .emit_with_provenance(&service, sdk.audience, &stamp)
        .map_err(|diagnostics| format!("cannot generate sdk.{}:\n{diagnostics}", sdk.name))
}

fn plan_one(
    file: &SdkFile,
    sdk: &Sdk,
    options: &Options,
    full: &Service,
    cru: bool,
) -> Result<SdkPlan, String> {
    let name = &sdk.name;
    let floor = sdk
        .version
        .as_deref()
        .map(|floor| {
            Version::parse(floor)
                .map_err(|error| format!("sdk.{name}.version: {floor:?} is not x.y.z: {error}"))
        })
        .transpose()?;
    let config = channel_config(sdk)?;
    let mut plan = SdkPlan {
        language: sdk.language.name().to_owned(),
        package: sdk.options.package.clone(),
        config: sdk.effective(file),
        config_sha256: sdk.config_sha256(file),
        channel: config.clone(),
        channel_description: None,
        last: None,
        compared_digest: None,
        decision: None,
        version: None,
        source_commit: None,
        source_repository: None,
        source_dirty: false,
        content_digest: None,
        tools: BTreeMap::new(),
        artifact: None,
        source_tree: None,
        distributions: Vec::new(),
    };
    let Some(config) = config else {
        // Built and tested, never versioned against anything.
        plan.version = sdk.version.clone().or_else(|| sdk.development_version());
        return Ok(plan);
    };
    let channel = crucible_sdk_release::open(&config, file.root())
        .map_err(|error| format!("sdk.{name}: {error}"))?;
    plan.channel_description = Some(channel.describe());
    let read = channel
        .read_last()
        .map_err(|error| format!("sdk.{name}: {error}"))?;
    // "Unchanged": the current inputs generated at the last release's
    // version digest the same as that release.
    let current = match read.last() {
        Some(last) => Some(
            sdk_files_digest(
                sdk.language,
                &emit(file, sdk, full, Some(&last.version.to_string()), None)?,
            )
            .map_err(|error| format!("sdk.{name}: {error}"))?,
        ),
        None => None,
    };
    // The release the SDK is a line of: never changes on an older one.
    let line = sdk.model(full)?;
    let service_version = line.version.clone();
    let (model_breaks, unjudged) = match read.last() {
        Some(last) => model_breaks(sdk, &line, last.model.as_deref()),
        None => (Vec::new(), None),
    };
    let generator_change = read
        .last()
        .map_or(Ok(provenance::ChangeKind::Patch), |last| {
            let previous = last
                .provenance
                .as_ref()
                .and_then(|record| record.generator_changes);
            provenance::generator_change_kind(sdk.language, previous)
        });
    let generator_unjudged = generator_change.as_ref().err().map(String::as_str);
    let change = match generator_change.as_ref() {
        Ok(provenance::ChangeKind::Breaking) => ChangeKind::Breaking,
        Ok(provenance::ChangeKind::Additive) => ChangeKind::Additive,
        Ok(provenance::ChangeKind::Patch) | Err(_) => ChangeKind::Patch,
    };
    let decision = choose(&Inputs {
        sdk: name,
        read: &read,
        current_digest: current.as_deref(),
        floor: floor.as_ref(),
        change,
        bump: options.bump.get(name).copied(),
        first_release: options.first_release.contains(name),
        cru_service_version: cru.then_some(service_version.as_str()),
        model_breaks: &model_breaks,
        unjudged: unjudged.as_deref().or(generator_unjudged),
    })
    .map_err(|error| error.to_string())?;
    plan.last = LastSummary::of(&read);
    plan.compared_digest = current;
    plan.version = decision.version.as_ref().map(ToString::to_string);
    plan.decision = Some(decision);
    Ok(plan)
}

/// What breaks between the model the last release exposes, its
/// `crucible-model.json`, and the one `line` gives this SDK now, as the
/// release rule judges it (docs/sdk-packaging.md, "Evidence for the
/// kind"): the guard's comparison with both families at error and no
/// exception, since an excepted finding is still a break. The second value
/// is why the model could not be compared when the rule must not guess
/// (`Inputs::unjudged`): a snapshot this crucible cannot read, or an SDK
/// line whose last release carries none, which nothing else would catch
/// since a line's `serviceVersion` never changes. A current-release SDK
/// whose last release has no snapshot compares nothing, as before.
fn model_breaks(sdk: &Sdk, line: &Service, last: Option<&str>) -> (Vec<String>, Option<String>) {
    let Some(text) = last else {
        let unjudged = sdk.api_version.as_ref().map(|release| {
            format!(
                "this line of release {release:?} has a last release without crucible-model.json"
            )
        });
        return (Vec::new(), unjudged);
    };
    let old = match crucible_ir::snapshot::read(text) {
        Ok(old) => old,
        Err(error) => {
            return (
                Vec::new(),
                Some(format!(
                    "the last release's crucible-model.json cannot be read ({error})"
                )),
            );
        }
    };
    // The model as its audience sees it. No client view: the comparison
    // takes it for the SDK family itself, and the wire family must see the
    // sender-signed operations the server still serves. A projection that
    // fails has failed the plan already, in `emit`.
    let Ok(current) = crucible_ir::project(line, sdk.audience) else {
        return (Vec::new(), None);
    };
    let breaks = crucible_policy::diff(&old, &current, &crucible_policy::Config::default())
        .findings
        .into_iter()
        .filter(|finding| finding.severity == crucible_policy::Severity::Error)
        .map(|finding| format!("{}: {}: {}", finding.rule, finding.shape, finding.message))
        .collect();
    (breaks, None)
}

/// Plans every selected SDK. Every SDK's error is reported in one run.
fn plan_all<'a>(
    file: &'a SdkFile,
    options: &Options,
    full: &Service,
) -> Result<Vec<(&'a Sdk, SdkPlan)>, String> {
    let cru = crate::is_cru_package(&file.join(&file.model));
    let mut planned = Vec::new();
    let mut errors = Vec::new();
    for sdk in file.selection(&options.sdks)?.0 {
        match plan_one(file, sdk, options, full, cru) {
            Ok(plan) => planned.push((sdk, plan)),
            Err(error) => errors.push(error),
        }
    }
    if errors.is_empty() {
        Ok(planned)
    } else {
        Err(errors.join("\n"))
    }
}

/// The npm channel `[docs]` is released to.
fn docs_channel(docs: &Docs) -> Result<Option<ChannelConfig>, String> {
    Ok(match &docs.channel {
        Some(Channel::Npm {
            url,
            access,
            dist_tag,
        }) => Some(ChannelConfig::Npm(NpmChannelConfig {
            registry: url.clone(),
            package: docs.package.clone(),
            access: access
                .as_deref()
                .map(|access| {
                    NpmAccess::parse(access).ok_or_else(|| format!("docs: access {access:?}"))
                })
                .transpose()?,
            dist_tag: dist_tag.clone(),
        })),
        // The file refuses any other channel for the reference.
        _ => None,
    })
}

/// The version of each SDK the reference describes, for its install
/// steps: the one this plan releases, else the last one on its channel. An
/// SDK without a channel, or with nothing released yet, has none, and the
/// reference describes it as a development package. An SDK this run does
/// not plan (`--sdk`) has its channel read here.
fn described_versions(
    file: &SdkFile,
    docs: &Docs,
    planned: &[(&Sdk, SdkPlan)],
) -> Result<Versions, String> {
    let mut versions = Versions::new();
    for sdk in crucible_codegen::sdks::visible_in(file, docs.audience) {
        let version = match planned.iter().find(|(other, _)| other.name == sdk.name) {
            Some((_, plan)) => plan
                .version
                .clone()
                .filter(|_| plan.channel.is_some())
                .or_else(|| plan.last.as_ref().map(|last| last.version.to_string())),
            None => match channel_config(sdk)? {
                Some(config) => crucible_sdk_release::open(&config, file.root())
                    .and_then(|channel| channel.read_last())
                    .map_err(|error| format!("docs: sdk.{}: {error}", sdk.name))?
                    .last()
                    .map(|last| last.version.to_string()),
                None => None,
            },
        };
        if let Some(version) = version {
            versions.insert(sdk.name.clone(), version);
        }
    }
    Ok(versions)
}

/// The reference package's files at `version`, stamped.
fn emit_docs(
    file: &SdkFile,
    docs: &Docs,
    full: &Service,
    version: Option<&str>,
    versions: &Versions,
    source: Option<Source>,
) -> Result<Vec<File>, String> {
    let stamp = Stamp {
        config_sha256: Some(docs.config_sha256(file)),
        source,
        ..Stamp::default()
    };
    sdk::docs_package(file, docs, full, version, versions, &stamp)
}

/// Plans `[docs]` after the SDKs it describes, as an SDK is planned:
/// unchanged when the reference generated at its last version, describing
/// the SDKs at the versions this plan gives them, digests the same as that
/// release. So an SDK release is a reference release too, and a model
/// change that reaches no SDK still is one.
fn plan_docs(
    file: &SdkFile,
    docs: &Docs,
    options: &Options,
    full: &Service,
    versions: &Versions,
) -> Result<SdkPlan, String> {
    let name = Docs::NAME;
    let floor = docs
        .version
        .as_deref()
        .map(|floor| {
            Version::parse(floor)
                .map_err(|error| format!("docs.version: {floor:?} is not x.y.z: {error}"))
        })
        .transpose()?;
    let config = docs_channel(docs)?;
    let mut plan = SdkPlan {
        language: Docs::LANGUAGE.to_owned(),
        package: Some(docs.package.clone()),
        config: docs.effective(file),
        config_sha256: docs.config_sha256(file),
        channel: config.clone(),
        channel_description: None,
        last: None,
        compared_digest: None,
        decision: None,
        version: None,
        source_commit: None,
        source_repository: None,
        source_dirty: false,
        content_digest: None,
        tools: BTreeMap::new(),
        artifact: None,
        source_tree: None,
        distributions: Vec::new(),
    };
    let Some(config) = config else {
        // Built, never versioned against anything.
        plan.version = Some(
            docs.version
                .clone()
                .unwrap_or_else(|| Docs::DEVELOPMENT_VERSION.to_owned()),
        );
        return Ok(plan);
    };
    let channel = crucible_sdk_release::open(&config, file.root())
        .map_err(|error| format!("{name}: {error}"))?;
    plan.channel_description = Some(channel.describe());
    let read = channel
        .read_last()
        .map_err(|error| format!("{name}: {error}"))?;
    let current = match read.last() {
        Some(last) => Some(
            files_digest(&emit_docs(
                file,
                docs,
                full,
                Some(&last.version.to_string()),
                versions,
                None,
            )?)
            .map_err(|error| format!("{name}: {error}"))?,
        ),
        None => None,
    };
    // A reference breaks no caller: its version says only that it changed,
    // so it never asks for a bump on a model break or a new service version.
    let decision = choose(&Inputs {
        sdk: name,
        read: &read,
        current_digest: current.as_deref(),
        floor: floor.as_ref(),
        change: ChangeKind::Patch,
        bump: options.bump.get(name).copied(),
        first_release: options.first_release.contains(name),
        cru_service_version: None,
        model_breaks: &[],
        unjudged: None,
    })
    .map_err(|error| error.to_string())?;
    plan.last = LastSummary::of(&read);
    plan.compared_digest = current;
    plan.version = decision.version.as_ref().map(ToString::to_string);
    plan.decision = Some(decision);
    Ok(plan)
}

/// How messages name a planned unit: `sdk.<name>`, or `docs`.
fn label(name: &str, plan: &SdkPlan) -> String {
    if plan.language == Docs::LANGUAGE {
        Docs::NAME.to_owned()
    } else {
        format!("sdk.{name}")
    }
}

fn record(file: &SdkFile, planned: &[(&Sdk, SdkPlan)], docs: Option<&SdkPlan>) -> PlanRecord {
    PlanRecord {
        schema_version: RECORD_SCHEMA,
        sdk_file: file.path.file_name().map_or_else(
            || sdk::FILE_NAME.into(),
            |name| name.to_string_lossy().into_owned(),
        ),
        generator: GeneratorRecord {
            version: env!("CARGO_PKG_VERSION").into(),
            revision: crucible_revision::recorded_revision(),
            changes: generator_changes(),
        },
        sdks: planned
            .iter()
            .map(|(sdk, plan)| (sdk.name.clone(), plan.clone()))
            .chain(docs.map(|plan| (Docs::NAME.to_owned(), plan.clone())))
            .collect(),
    }
}

/// Whether `build` builds this SDK: it has no channel, or the plan
/// releases it.
fn builds(plan: &SdkPlan) -> bool {
    plan.channel.is_none() || plan.version.is_some()
}

/// `crucible sdk plan`: prints each SDK's last version, change, next
/// version and why. Writes nothing.
pub(crate) fn plan(file: &SdkFile, args: &PlanArgs, json: bool) -> Result<(), String> {
    let options = args.options(file)?;
    let full = lower(file)?;
    let planned = plan_all(file, &options, &full)?;
    let docs = match file.selection(&options.sdks)?.1 {
        Some(docs) => {
            let versions = described_versions(file, docs, &planned)?;
            Some(plan_docs(file, docs, &options, &full, &versions)?)
        }
        None => None,
    };
    let record = record(file, &planned, docs.as_ref());
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&record).expect("JSON serializes")
        );
    } else {
        print_plan(&record);
    }
    warn(&record);
    Ok(())
}

fn warn(record: &PlanRecord) {
    for plan in record.sdks.values() {
        for warning in plan.decision.iter().flat_map(|decision| &decision.warnings) {
            eprintln!("warning: {warning}");
        }
    }
}

fn print_plan(record: &PlanRecord) {
    for (name, plan) in &record.sdks {
        let name = label(name, plan);
        let Some(channel) = &plan.channel_description else {
            println!(
                "{name}: no channel; built at {}, not released",
                plan.version.as_deref().unwrap_or("no version")
            );
            continue;
        };
        println!("{name}  {channel}");
        match &plan.last {
            Some(last) => println!(
                "  last  {} ({})",
                last.version,
                last.artifact.chars().take(19).collect::<String>()
            ),
            None => println!("  last  none"),
        }
        let Some(decision) = &plan.decision else {
            continue;
        };
        match &decision.version {
            None => println!(
                "  next  unchanged since {}: no release",
                plan.last
                    .as_ref()
                    .map_or_else(String::new, |last| last.version.to_string())
            ),
            Some(version) => {
                println!("  next  {version}");
                for reason in &decision.reasons {
                    println!("        {reason}");
                }
            }
        }
    }
}

/// `crucible sdk build`: plans, then packages each SDK the plan releases
/// (and each SDK without a channel), points its `out` at the release,
/// reconciles lockfiles, runs its consumer tests, and records the release.
pub(crate) fn build(
    file: &SdkFile,
    args: &PlanArgs,
    out: &Path,
    allow_dirty: bool,
) -> Result<(), String> {
    let out = std::path::absolute(out).map_err(|error| error.to_string())?;
    if fs::read_dir(&out).is_ok_and(|mut entries| entries.next().is_some()) {
        return Err(format!(
            "{} is not empty; a release builds in a fresh directory",
            shown(&out)
        ));
    }
    let options = args.options(file)?;
    let full = lower(file)?;
    let mut planned = plan_all(file, &options, &full)?;
    // What would fail late fails before anything is built.
    let mut refused = Vec::new();
    for (sdk, plan) in &planned {
        if !builds(plan) {
            continue;
        }
        if sdk.options.runtime_path.is_some()
            && !matches!(plan.channel, Some(ChannelConfig::Cargo(_)))
        {
            refused.push(format!(
                "sdk.{}: a release refuses a local runtime_path, which no consumer can resolve; use runtime = {{ git, rev, version }}",
                sdk.name
            ));
        }
        for lockfile in &sdk.lockfiles {
            if !file.join(lockfile).is_file() {
                refused.push(format!(
                    "sdk.{}.lockfiles: {lockfile} does not exist (paths are relative to {})",
                    sdk.name,
                    shown(file.root())
                ));
            }
        }
    }
    if !refused.is_empty() {
        return Err(refused.join("\n"));
    }
    // Two `out`s that alias would overwrite each other.
    file.check_outs()?;
    fs::create_dir_all(&out).map_err(|error| format!("cannot create {}: {error}", shown(&out)))?;
    let mut built: Vec<(&Sdk, Vec<File>)> = Vec::new();
    for (sdk, plan) in &mut planned {
        if !builds(plan) {
            continue;
        }
        let files = package(file, sdk, plan, &full, &out, allow_dirty)?;
        built.push((sdk, files));
    }
    // The reference last: it describes the SDKs at the versions planned.
    let mut docs = match file.selection(&options.sdks)?.1 {
        Some(docs) => {
            let versions = described_versions(file, docs, &planned)?;
            let mut plan = plan_docs(file, docs, &options, &full, &versions)?;
            let files = if builds(&plan) {
                Some(package_docs(
                    file,
                    docs,
                    &mut plan,
                    &full,
                    &versions,
                    &out,
                    allow_dirty,
                )?)
            } else {
                None
            };
            Some((docs, plan, files))
        }
        None => None,
    };
    let record = record(file, &planned, docs.as_ref().map(|(_, plan, _)| plan));
    let plan_path = out.join(PLAN_FILE);
    write_json(&plan_path, &record)
        .map_err(|error| format!("cannot write {PLAN_FILE}: {error}"))?;
    let mut release = ReleaseRecord {
        schema_version: RECORD_SCHEMA,
        plan_sha256: Some(
            sha256_file(&plan_path).map_err(|error| format!("cannot hash {PLAN_FILE}: {error}"))?,
        ),
        sdks: BTreeMap::new(),
    };
    for (sdk, files) in &built {
        let plan = &record.sdks[&sdk.name];
        // Point `out` at the release, so a path dependency resolves to the
        // sources being released.
        let target = file.join(&sdk.out);
        // Again before each write: writing one `out` creates directories
        // another may alias.
        file.check_outs()?;
        crucible_codegen::write(&target, files).map_err(|error| {
            format!(
                "sdk.{}: cannot write {}: {error}{}",
                sdk.name,
                sdk.out,
                pre_crucible_hint(&error.to_string(), &sdk.out)
            )
        })?;
        only_release_files(&format!("sdk.{}", sdk.name), &sdk.out, &target)?;
        test(file, sdk, plan, files, &out)?;
        let artifact = plan.artifact.clone().expect("built above");
        release.sdks.insert(
            sdk.name.clone(),
            SdkRelease {
                version: plan.version.clone(),
                channel: plan.channel.is_some(),
                reasons: plan
                    .decision
                    .iter()
                    .flat_map(|decision| &decision.reasons)
                    .map(ToString::to_string)
                    .collect(),
                config_sha256: plan.config_sha256.clone(),
                content_digest: plan.content_digest.clone(),
                artifact,
                source_tree: plan.source_tree.clone(),
                distributions: plan.distributions.clone(),
            },
        );
    }
    if let Some((docs, plan, Some(files))) = docs.take() {
        let target = file.join(&docs.out);
        file.check_outs()?;
        crucible_codegen::write(&target, &files)
            .map_err(|error| format!("docs: cannot write {}: {error}", docs.out))?;
        only_release_files(Docs::NAME, &docs.out, &target)?;
        release.sdks.insert(
            Docs::NAME.to_owned(),
            SdkRelease {
                version: plan.version.clone(),
                channel: plan.channel.is_some(),
                reasons: plan
                    .decision
                    .iter()
                    .flat_map(|decision| &decision.reasons)
                    .map(ToString::to_string)
                    .collect(),
                config_sha256: plan.config_sha256.clone(),
                content_digest: plan.content_digest.clone(),
                artifact: plan.artifact.clone().expect("built above"),
                source_tree: None,
                distributions: Vec::new(),
            },
        );
    }
    write_json(&out.join(RELEASE_FILE), &release)
        .map_err(|error| format!("cannot write {RELEASE_FILE}: {error}"))?;
    print_plan(&record);
    warn(&record);
    if release.sdks.is_empty() {
        println!(
            "nothing to release: every SDK is unchanged, so nothing was built or tested; {} lists none",
            shown(&out.join(RELEASE_FILE))
        );
    } else {
        println!(
            "built and tested {} SDK(s) in {}",
            release.sdks.len(),
            shown(&out)
        );
    }
    Ok(())
}

/// The remedy for an `out` that a pre-Crucible export left behind.
pub(crate) fn pre_crucible_hint(error: &str, out: &str) -> String {
    if error.contains("did not write") {
        format!(
            "\nhint: if {out} holds an export from before Crucible tracked its files, delete {out} once and run `crucible sdk generate`; it is generated output"
        )
    } else {
        String::new()
    }
}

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
fn only_release_files(label: &str, declared: &str, out: &Path) -> Result<(), String> {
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
fn package_docs(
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
fn package(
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
fn test(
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

/// The program a test or packaging command names. On Windows a bare name
/// is looked up on `PATH` with each `PATHEXT` extension, as a shell does,
/// so `npm` finds `npm.cmd` and one SDK file serves Linux CI and Windows.
pub(crate) fn program(name: &str) -> PathBuf {
    if !cfg!(windows) || name.contains(['/', '\\']) || Path::new(name).extension().is_some() {
        return PathBuf::from(name);
    }
    let extensions = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
    let directories = std::env::var_os("PATH").unwrap_or_default();
    for directory in std::env::split_paths(&directories) {
        for extension in extensions
            .split(';')
            .filter(|extension| !extension.is_empty())
        {
            let candidate = directory.join(format!("{name}{}", extension.to_ascii_lowercase()));
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    PathBuf::from(name)
}

/// A path for a message, with one separator.
pub(crate) fn shown(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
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
