//! `crucible-sdk.toml`: the SDKs a service declares (docs/sdk-packaging.md,
//! "Declaring SDKs"), and the one resolver that turns the file into each
//! SDK's effective configuration. `crucible sdk` and `crucible_build` both
//! read it here, so they cannot disagree about what the file means.

mod client;
#[cfg(feature = "docs")]
mod docs;
mod language;
mod parse;
mod revision;
mod source;

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

#[cfg(feature = "docs")]
pub use docs::{OPENAPI_FILE, package as docs_package};
pub use language::Language;
pub use revision::{Pin, check_revision, pinned_revisions};
pub use source::{docs_source, source};

/// The SDK file's name, found in a directory or its nearest parent.
pub const FILE_NAME: &str = "crucible-sdk.toml";

/// The SDK file schema this resolver reads.
pub const SCHEMA_VERSION: i64 = 1;

/// A parsed and checked `crucible-sdk.toml`.
#[derive(Debug, Clone, PartialEq)]
pub struct SdkFile {
    /// The file itself; every path in it is relative to its directory.
    pub path: PathBuf,
    /// A `.cru` package directory.
    pub model: String,
    /// The service to generate, when the model has several.
    pub service: Option<String>,
    /// Each `[sdk.<name>]`, by name.
    pub sdks: BTreeMap<String, Sdk>,
    /// `[docs]`: the API reference package released beside the SDKs.
    pub docs: Option<Docs>,
}

/// `[docs]`: the service's API reference as a package (docs/sdk-releases.md,
/// "Release the API reference"). It holds what `crucible generate docs
/// --sdks` writes, described at the versions the SDKs are released at, so
/// a documentation site installs one version of it instead of regenerating
/// the reference from the model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Docs {
    /// The npm package name, `@scope/name` or `name`.
    pub package: String,
    pub audience: crucible_ir::Audience,
    /// Where `describe.json` carries the operations' JSON Schemas.
    pub schemas: DocsSchemas,
    /// Where `crucible sdk generate` writes the development export.
    pub out: String,
    /// The version floor, as an SDK's.
    pub version: Option<String>,
    /// Whether the package also holds `openapi.json`, the service as an
    /// OpenAPI 3.1 document, for tools that read one.
    pub openapi: bool,
    /// The API server URL `openapi.json` names; relative paths without one.
    pub endpoint: Option<String>,
    pub description: Option<String>,
    pub repository: Option<String>,
    pub homepage: Option<String>,
    pub license: Option<String>,
    pub private: bool,
    pub provenance: Provenance,
    /// An npm channel; the reference is released nowhere without one.
    pub channel: Option<Channel>,
}

/// `schemas` of `[docs]`: `crucible generate docs --schemas`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DocsSchemas {
    #[default]
    Inline,
    Shared,
    Omit,
}

impl DocsSchemas {
    pub fn name(self) -> &'static str {
        match self {
            Self::Inline => "inline",
            Self::Shared => "shared",
            Self::Omit => "omit",
        }
    }
}

impl Docs {
    /// The name `[docs]` takes in a release's records, messages and
    /// `--sdk`, `--bump` and `--first-release`: no SDK may be called it.
    pub const NAME: &'static str = "docs";

    /// What a release's `crucible.json` and records name as its language.
    pub const LANGUAGE: &'static str = "docs";

    /// The version a development export carries.
    pub const DEVELOPMENT_VERSION: &'static str = "0.0.0-dev";

    /// Everything that decides what is generated and released, as
    /// [`Sdk::effective`] gives it for an SDK.
    pub fn effective(&self, file: &SdkFile) -> Value {
        let mut map = serde_json::Map::new();
        map.insert("model".into(), json!(file.model));
        map.insert("service".into(), json!(file.service));
        map.insert("package".into(), json!(self.package));
        map.insert(
            "audience".into(),
            json!(match self.audience {
                crucible_ir::Audience::External => "external",
                crucible_ir::Audience::Internal => "internal",
            }),
        );
        map.insert("schemas".into(), json!(self.schemas.name()));
        map.insert("openapi".into(), json!(self.openapi));
        map.insert("endpoint".into(), json!(self.endpoint));
        map.insert("out".into(), json!(self.out));
        map.insert("version".into(), json!(self.version));
        map.insert("description".into(), json!(self.description));
        map.insert("repository".into(), json!(self.repository));
        map.insert("homepage".into(), json!(self.homepage));
        map.insert("license".into(), json!(self.license));
        map.insert("private".into(), json!(self.private));
        map.insert("provenance".into(), json!(self.provenance));
        map.insert(
            "channel".into(),
            match &self.channel {
                Some(Channel::Npm {
                    url,
                    access,
                    dist_tag,
                }) => json!({"npm": url, "access": access, "dist_tag": dist_tag}),
                _ => Value::Null,
            },
        );
        // The SDKs the reference describes decide its sdks.json.
        map.insert(
            "sdks".into(),
            json!(
                crate::sdks::visible_in(file, self.audience)
                    .iter()
                    .map(|sdk| (sdk.name.clone(), sdk.config_sha256(file)))
                    .collect::<BTreeMap<_, _>>()
            ),
        );
        canonical(&Value::Object(map))
    }

    /// The SHA-256 of [`Docs::effective`], as [`Sdk::config_sha256`].
    pub fn config_sha256(&self, file: &SdkFile) -> String {
        let text = serde_json::to_string(&self.effective(file)).expect("JSON serializes");
        crate::provenance::hex(&Sha256::digest(text.as_bytes()))
    }
}

/// One declared SDK, with `[defaults]` applied.
#[derive(Debug, Clone, PartialEq)]
pub struct Sdk {
    pub name: String,
    pub language: Language,
    pub audience: crucible_ir::Audience,
    /// The release this SDK is a line of (`api_version`, decision 76):
    /// generated from the current model as that release sees it, sending
    /// it in `Crucible-Version`. `None` is the current release.
    pub api_version: Option<String>,
    /// Where `crucible sdk generate` writes the development export.
    pub out: String,
    /// The version floor (see Versions); development exports ignore it.
    pub version: Option<String>,
    pub options: LanguageOptions,
    pub metadata: Metadata,
    /// Consumer test commands, as argument arrays.
    pub test: Vec<Vec<String>>,
    /// Lockfiles whose entry for this SDK a release reconciles.
    pub lockfiles: Vec<String>,
    pub channel: Option<Channel>,
}

/// The generator's own options, as the file spells them (snake case).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LanguageOptions {
    pub package: Option<String>,
    pub group_id: Option<String>,
    pub artifact_id: Option<String>,
    pub package_id: Option<String>,
    pub module_name: Option<String>,
    pub namespace: Option<String>,
    pub prefix: Option<String>,
    pub module_path: Option<String>,
    pub client_name: Option<String>,
    pub endpoint: Option<Endpoint>,
    pub middleware: Vec<String>,
    pub package_json: Option<Value>,
    pub runtime: Option<Runtime>,
    /// A local runtime crate for development, relative to the SDK file.
    pub runtime_path: Option<String>,
}

/// A default endpoint: written in the file, or read from the environment
/// when generating.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Endpoint {
    Url(String),
    /// `{ env = "NAME" }`. `value` is filled by [`resolve`], never by [`load`].
    Env {
        name: String,
        value: Option<String>,
    },
}

impl Endpoint {
    /// The endpoint's value, once resolved.
    pub fn value(&self) -> Option<&str> {
        match self {
            Self::Url(url) => Some(url),
            Self::Env { value, .. } => value.as_deref(),
        }
    }
}

/// The Rust runtime a Cargo SDK depends on: `runtime = { git, rev, version }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Runtime {
    pub git: String,
    pub rev: String,
    pub version: String,
}

/// The common keys, with file paths as the SDK file names them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Metadata {
    pub description: Option<String>,
    pub repository: Option<String>,
    pub homepage: Option<String>,
    pub documentation: Option<String>,
    pub license: Option<String>,
    pub license_file: Option<String>,
    pub authors: Vec<String>,
    pub readme: Option<String>,
    /// A file copied in as `AGENTS.md` in place of the generated one.
    pub agents: Option<String>,
    pub keywords: Vec<String>,
    pub private: bool,
    pub provenance: Provenance,
}

pub use crucible_codegen_common::provenance::Provenance;

/// Where a release is published.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Channel {
    /// An npm registry, GitHub Packages included.
    Npm {
        url: String,
        access: Option<String>,
        dist_tag: String,
    },
    /// A Python package index.
    Pypi { url: String },
    /// A sparse Cargo registry.
    Cargo { registry: String },
    /// Git tags on a distribution repository.
    Git {
        url: String,
        /// Consumer URL for generated installation guidance; publishing uses `url`.
        install_url: Option<String>,
        branch: String,
        path: String,
        tag: String,
        adopt: Vec<String>,
    },
}

impl Channel {
    /// Whether this is a public registry's default, where a private or
    /// internal SDK must never go.
    pub fn is_public(&self) -> bool {
        match self {
            // Parsed and canonicalized, so no spelling of the public
            // registry's host passes as private.
            Self::Npm { url, .. } => crucible_codegen_common::metadata::is_public_npm_registry(url),
            Self::Git { .. } => false,
            Self::Cargo { registry } => {
                crucible_codegen_common::metadata::is_public_cargo_registry(registry)
            }
            Self::Pypi { url } => crucible_codegen_common::metadata::is_public_pypi_registry(url),
        }
    }
}

/// Every problem in an SDK file, each at its key. One run reports them all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Errors(pub Vec<String>);

impl fmt::Display for Errors {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0.join("\n"))
    }
}

impl std::error::Error for Errors {}

/// The SDK file in `start` or its nearest parent, up to the repository root
/// (the first directory holding `.git`).
pub fn find(start: &Path) -> Option<PathBuf> {
    for directory in start.ancestors() {
        let candidate = directory.join(FILE_NAME);
        if candidate.is_file() {
            return Some(candidate);
        }
        if directory.join(".git").exists() {
            return None;
        }
    }
    None
}

/// Parses and checks an SDK file, without reading the environment: an
/// `endpoint = { env = ".." }` stays unresolved.
pub fn load(path: &Path) -> Result<SdkFile, Errors> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| Errors(vec![format!("cannot read {}: {error}", path.display())]))?;
    parse::parse(path, &text)
}

/// Each SDK's effective configuration: [`load`], then every
/// `endpoint = { env = "NAME" }` read from the environment.
pub fn resolve(path: &Path) -> Result<SdkFile, Errors> {
    resolve_with(path, |name| std::env::var(name).ok())
}

/// [`resolve`], reading variables through `env`.
pub fn resolve_with(path: &Path, env: impl Fn(&str) -> Option<String>) -> Result<SdkFile, Errors> {
    let mut file = load(path)?;
    file.resolve_endpoints(&[], env)?;
    Ok(file)
}

impl SdkFile {
    /// Reads every `endpoint = { env = "NAME" }` of the SDKs named in
    /// `names` (every SDK when it is empty) through `env`. A variable must
    /// be set to an http(s) URL without credentials. The other SDKs keep
    /// their unresolved endpoints, so selecting one SDK never needs the
    /// others' environment.
    pub fn resolve_endpoints(
        &mut self,
        names: &[String],
        env: impl Fn(&str) -> Option<String>,
    ) -> Result<(), Errors> {
        let mut errors = Vec::new();
        for (name, sdk) in &mut self.sdks {
            if !names.is_empty() && !names.contains(name) {
                continue;
            }
            let Some(Endpoint::Env {
                name: variable,
                value,
            }) = &mut sdk.options.endpoint
            else {
                continue;
            };
            let at = format!("{}: sdk.{name}.endpoint", self.path.display());
            match env(variable).filter(|value| !value.is_empty()) {
                Some(found) => match crucible_codegen_common::metadata::url_problem(&found) {
                    None => *value = Some(found),
                    Some(problem) => errors.push(format!("{at}: {variable}: {problem}")),
                },
                None => errors.push(format!(
                    "{at}: the environment variable {variable} is not set"
                )),
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(Errors(errors))
        }
    }

    /// Refuses, before anything is written, two SDKs whose `out`s are one
    /// directory, or one inside the other, as the filesystem resolves them
    /// now: through links, 8.3 short names and case folding, which the
    /// file's spelling cannot show. Run it again before each SDK is written,
    /// since writing one creates the directories another may alias.
    pub fn check_outs(&self) -> Result<(), String> {
        let resolved: Vec<(&str, PathBuf)> = self
            .sdks
            .values()
            .map(|sdk| (sdk.name.as_str(), sdk.out.as_str()))
            .chain(self.docs.iter().map(|docs| (Docs::NAME, docs.out.as_str())))
            .map(|(name, out)| (name, resolve_existing(&self.join(out))))
            .collect();
        let key = |path: &Path| {
            path.components()
                .map(|component| component.as_os_str().to_string_lossy().to_uppercase())
                .collect::<Vec<_>>()
        };
        for (index, (name, path)) in resolved.iter().enumerate() {
            for (other, other_path) in &resolved[..index] {
                let (a, b) = (key(path), key(other_path));
                if a.starts_with(&b) || b.starts_with(&a) {
                    return Err(format!(
                        "sdk.{name}.out and sdk.{other}.out resolve to overlapping directories ({} and {}); each SDK needs its own",
                        path.display(),
                        other_path.display()
                    ));
                }
            }
        }
        Ok(())
    }

    /// [`SdkFile::root`], or `.` when the file was named without a directory.
    pub(crate) fn root_or_current(&self) -> &Path {
        let root = self.root();
        if root.as_os_str().is_empty() {
            Path::new(".")
        } else {
            root
        }
    }

    /// The directory every path in the file is relative to.
    pub fn root(&self) -> &Path {
        self.path.parent().unwrap_or(Path::new("."))
    }

    /// A path from the file (written with `/`), joined segment by segment
    /// so it displays with the platform's one separator.
    pub fn join(&self, relative: &str) -> PathBuf {
        relative
            .split('/')
            .filter(|segment| !segment.is_empty())
            .fold(self.root().to_path_buf(), |path, segment| {
                path.join(segment)
            })
    }

    /// The SDKs named in `names`, or every SDK when `names` is empty. An
    /// unknown name is an error naming the declared ones.
    pub fn select(&self, names: &[String]) -> Result<Vec<&Sdk>, String> {
        if names.is_empty() {
            return Ok(self.sdks.values().collect());
        }
        names
            .iter()
            .map(|name| {
                self.sdks.get(name).ok_or_else(|| {
                    format!(
                        "{} declares no SDK {name:?}; it declares {}",
                        self.path.display(),
                        self.sdks
                            .keys()
                            .map(|name| format!("{name:?}"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                })
            })
            .collect()
    }

    /// What `names` select of the file's SDKs and its `[docs]` reference
    /// ([`Docs::NAME`]): everything when `names` is empty. With `[docs]`
    /// declared, `docs` alone selects the reference and no SDK.
    pub fn selection(&self, names: &[String]) -> Result<(Vec<&Sdk>, Option<&Docs>), String> {
        let Some(docs) = &self.docs else {
            return Ok((self.select(names)?, None));
        };
        if names.is_empty() {
            return Ok((self.select(names)?, Some(docs)));
        }
        let sdks: Vec<String> = names
            .iter()
            .filter(|name| *name != Docs::NAME)
            .cloned()
            .collect();
        let selected = names.len() != sdks.len();
        let sdks = if sdks.is_empty() {
            Vec::new()
        } else {
            self.select(&sdks)?
        };
        Ok((sdks, selected.then_some(docs)))
    }

    /// The whole file's effective configuration, as `crucible sdk config
    /// --json` prints it: every SDK's, with its digest.
    pub fn to_json(&self) -> Value {
        let sdks: serde_json::Map<String, Value> = self
            .sdks
            .iter()
            .map(|(name, sdk)| {
                let mut effective = sdk.effective(self);
                effective
                    .as_object_mut()
                    .expect("an SDK's configuration is an object")
                    .insert("config_sha256".into(), json!(sdk.config_sha256(self)));
                (name.clone(), effective)
            })
            .collect();
        json!({
            "schema_version": SCHEMA_VERSION,
            "file": self.path.display().to_string(),
            "model": self.model,
            "service": self.service,
            "sdks": sdks,
            "docs": self.docs.as_ref().map(|docs| {
                let mut effective = docs.effective(self);
                effective
                    .as_object_mut()
                    .expect("the reference's configuration is an object")
                    .insert("config_sha256".into(), json!(docs.config_sha256(self)));
                effective
            }),
        })
    }
}

impl Sdk {
    /// This SDK's effective configuration: everything that decides what is
    /// generated and released, with paths as the file names them, so the
    /// same file digests the same on every machine.
    pub fn effective(&self, file: &SdkFile) -> Value {
        let mut map = serde_json::Map::new();
        let mut set = |key: &str, value: Value| {
            if !value.is_null() {
                map.insert(key.into(), value);
            }
        };
        set("name", json!(self.name));
        set("language", json!(self.language.name()));
        set(
            "audience",
            json!(match self.audience {
                crucible_ir::Audience::External => "external",
                crucible_ir::Audience::Internal => "internal",
            }),
        );
        set("api_version", json!(self.api_version));
        set("model", json!(file.model));
        set("service", json!(file.service));
        set("out", json!(self.out));
        set("version", json!(self.version));
        let options = &self.options;
        for (key, value) in [
            ("package", &options.package),
            ("group_id", &options.group_id),
            ("artifact_id", &options.artifact_id),
            ("package_id", &options.package_id),
            ("module_name", &options.module_name),
            ("namespace", &options.namespace),
            ("prefix", &options.prefix),
            ("module_path", &options.module_path),
            ("client_name", &options.client_name),
            ("runtime_path", &options.runtime_path),
        ] {
            set(key, json!(value));
        }
        match &options.endpoint {
            Some(Endpoint::Url(url)) => set("endpoint", json!(url)),
            Some(Endpoint::Env { name, value }) => {
                set("endpoint", json!(value));
                set("endpoint_env", json!(name));
            }
            None => {}
        }
        if !options.middleware.is_empty() {
            set("middleware", json!(options.middleware));
        }
        set(
            "package_json",
            options.package_json.clone().unwrap_or(Value::Null),
        );
        if let Some(runtime) = &options.runtime {
            set(
                "runtime",
                json!({ "git": runtime.git, "rev": runtime.rev, "version": runtime.version }),
            );
        }
        let metadata = &self.metadata;
        for (key, value) in [
            ("description", &metadata.description),
            ("repository", &metadata.repository),
            ("homepage", &metadata.homepage),
            ("documentation", &metadata.documentation),
            ("license", &metadata.license),
            ("license_file", &metadata.license_file),
            ("readme", &metadata.readme),
            ("agents", &metadata.agents),
        ] {
            set(key, json!(value));
        }
        if !metadata.authors.is_empty() {
            set("authors", json!(metadata.authors));
        }
        if !metadata.keywords.is_empty() {
            set("keywords", json!(metadata.keywords));
        }
        set("private", json!(metadata.private));
        set("provenance", json!(metadata.provenance));
        if !self.test.is_empty() {
            set("test", json!(self.test));
        }
        if !self.lockfiles.is_empty() {
            set("lockfiles", json!(self.lockfiles));
        }
        match &self.channel {
            Some(Channel::Npm {
                url,
                access,
                dist_tag,
            }) => {
                let mut channel = json!({ "npm": url, "dist_tag": dist_tag });
                if let Some(access) = access {
                    channel["access"] = json!(access);
                }
                set("channel", channel);
            }
            Some(Channel::Cargo { registry }) => set("channel", json!({"cargo": registry})),
            Some(Channel::Pypi { url }) => set("channel", json!({"pypi": url})),
            Some(Channel::Git {
                url,
                install_url,
                branch,
                path,
                tag,
                adopt,
            }) => {
                let mut channel = json!({ "git": url, "branch": branch, "path": path, "tag": tag, "adopt": adopt });
                if let Some(install_url) = install_url {
                    channel["install_url"] = json!(install_url);
                }
                set("channel", channel);
            }
            None => {}
        }
        canonical(&Value::Object(map))
    }

    /// The SHA-256 of [`Sdk::effective`] as compact JSON with sorted keys:
    /// `configSha256` in `crucible.json`, and the release record's digest.
    pub fn config_sha256(&self, file: &SdkFile) -> String {
        let text = serde_json::to_string(&self.effective(file)).expect("JSON serializes");
        crate::provenance::hex(&Sha256::digest(text.as_bytes()))
    }

    /// The model this SDK is generated from: `service`, the current model
    /// as lowered with its versions, as this SDK's release sees it (its
    /// line), or `service` itself for the current release. A release the
    /// chain does not have is an error naming the supported ones. Its
    /// audience is still to be projected.
    pub fn model<'a>(
        &self,
        service: &'a crucible_ir::ir::Service,
    ) -> Result<std::borrow::Cow<'a, crucible_ir::ir::Service>, String> {
        match &self.api_version {
            None => Ok(std::borrow::Cow::Borrowed(service)),
            Some(release) => crucible_ir::versions::line(service, release)
                .map(std::borrow::Cow::Owned)
                .map_err(|diagnostics| format!("sdk.{}.api_version: {diagnostics}", self.name)),
        }
    }

    /// The version `crucible sdk generate` writes: the CLI's development
    /// version for the language, or none (Go).
    pub fn development_version(&self) -> Option<String> {
        self.language.development_version()
    }
}

/// `value` with every object's keys sorted, whatever order the JSON map
/// keeps, so a digest never depends on how the file was written.
pub(crate) fn canonical(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            Value::Object(
                keys.into_iter()
                    .map(|key| (key.clone(), canonical(&map[key])))
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.iter().map(canonical).collect()),
        other => other.clone(),
    }
}

/// What a build script reads from an SDK file: its `model` and its SDK
/// names, and nothing else. See [`declared`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Declared {
    pub model: Option<String>,
    pub names: Vec<String>,
}

/// The SDK file's `model` and SDK names, read leniently: `None` when it is
/// not TOML at all. A file `crucible sdk` would refuse for any other reason
/// still names its SDKs.
pub fn declared(path: &Path) -> Option<Declared> {
    let table: toml::Table = std::fs::read_to_string(path).ok()?.parse().ok()?;
    let model = table
        .get("model")
        .and_then(toml::Value::as_str)
        .map(str::to_owned);
    let names = table
        .get("sdk")
        .and_then(toml::Value::as_table)
        .map(|sdks| sdks.keys().cloned().collect())
        .unwrap_or_default();
    Some(Declared { model, names })
}

/// The SDK file in `start` or its nearest parent, inside the Git repository
/// holding `start`: `None` outside one, so a packaged or vendored crate never
/// reaches a file that belongs to whoever builds it.
pub fn find_in_repository(start: &Path) -> Option<PathBuf> {
    let root = start
        .ancestors()
        .find(|directory| directory.join(".git").exists())?;
    find(start).filter(|path| path.starts_with(root))
}

/// `path` as the filesystem resolves it: its deepest existing ancestor
/// canonicalized, with the components that do not exist yet appended.
fn resolve_existing(path: &Path) -> PathBuf {
    let mut missing = Vec::new();
    let mut existing = path;
    loop {
        if let Ok(canonical) = existing.canonicalize() {
            return missing
                .iter()
                .rev()
                .fold(canonical, |path: PathBuf, part| path.join(part));
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                missing.push(name.to_owned());
                existing = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}
