//! Schema-2 package records shared by native generators and the SDK dispatcher.

use std::sync::OnceLock;

use crucible_ir::{Audience, ir::Service};
use serde::Serialize;
use sha2::{Digest, Sha256};

/// The provenance record's file name, at the package root.
pub const PROVENANCE_FILE: &str = "crucible.json";
/// The audience-projected compiled model's file name, beside it.
pub const MODEL_FILE: &str = "crucible-model.json";
/// The generated-file ownership manifest's name.
pub const OWNERSHIP_FILE: &str = ".crucible";
/// The `crucible.json` schema this generator writes. Files without a
/// `schemaVersion` read as 1.
pub const SCHEMA_VERSION: u32 = 2;
/// The content digest format. A change to any of its rules is a new label.
pub const CONTENT_LABEL: &str = "crucible-content-1";

/// The reviewed log of generator and runtime changes that move SDKs.
pub const CHANGE_LOG: &str = include_str!("../sdk-changes.toml");

/// The generator's latest change number.
pub fn change_counter() -> u64 {
    static COUNTER: OnceLock<u64> = OnceLock::new();
    *COUNTER.get_or_init(|| {
        let log: toml::Value = CHANGE_LOG.parse().expect("valid SDK change log");
        log["change"]
            .as_array()
            .and_then(|changes| changes.last())
            .and_then(|change| change["id"].as_integer())
            .and_then(|id| id.try_into().ok())
            .expect("the SDK change log has an id")
    })
}

/// How much provenance a package carries.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Provenance {
    #[default]
    Full,
    Minimal,
}

/// The Git checkout a release was built from (`crucible sdk build` only:
/// development exports carry no source).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Source {
    /// The service repository, without credentials, when it has a remote.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    pub commit: String,
    /// Some input was untracked or modified, and `--allow-dirty` let it through.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub dirty: bool,
}

/// What `crucible.json` records beyond what the generator knows itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stamp {
    /// The SHA-256 of the SDK's effective configuration, for an SDK declared
    /// in `crucible-sdk.toml`.
    pub config_sha256: Option<String>,
    pub source: Option<Source>,
    pub provenance: Provenance,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Record<'a> {
    schema_version: u32,
    generator: &'static str,
    generator_version: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    generator_revision: Option<String>,
    generator_changes: u64,
    language: &'a str,
    package: &'a str,
    package_version: &'a str,
    audience: &'static str,
    service: String,
    service_version: &'a str,
    schema_sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    config_sha256: Option<&'a str>,
    content_digest: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<&'a Source>,
}

/// The package identity `crucible.json` names.
pub struct Package<'a> {
    pub language: &'a str,
    pub name: &'a str,
    pub version: &'a str,
}

/// Builds the provenance and model for the projected service.
pub fn records<'a>(
    service: &Service,
    audience: Audience,
    package: &Package<'_>,
    stamp: &Stamp,
    files: impl IntoIterator<Item = (&'a str, &'a [u8], bool)>,
) -> Result<[(&'static str, String); 2], String> {
    let schema = serde_json::to_string(&crate::schema(service, str::to_owned))
        .expect("the wire schema serializes");
    let full = stamp.provenance == Provenance::Full;
    let record = Record {
        schema_version: SCHEMA_VERSION,
        generator: "crucible",
        generator_version: env!("CARGO_PKG_VERSION"),
        generator_revision: full.then(crucible_revision::recorded_revision).flatten(),
        generator_changes: change_counter(),
        language: package.language,
        package: package.name,
        package_version: package.version,
        audience: match audience {
            Audience::External => "external",
            Audience::Internal => "internal",
        },
        service: service.id.to_string(),
        service_version: &service.version,
        schema_sha256: hex(&Sha256::digest(schema.as_bytes())),
        config_sha256: stamp.config_sha256.as_deref(),
        content_digest: content_digest(files)?,
        source: stamp.source.as_ref().filter(|_| full),
    };
    let mut text = serde_json::to_string_pretty(&record).expect("provenance serializes");
    text.push('\n');
    let model = crucible_ir::snapshot::write_contract(
        service,
        &format!("crucible {}", env!("CARGO_PKG_VERSION")),
    );
    Ok([(PROVENANCE_FILE, text), (MODEL_FILE, model)])
}

/// `crucible-content-1`: the package's files as generated, except
/// `crucible.json`, `crucible-model.json` and `.crucible`. After the label,
/// one record per file, sorted by path bytes: the path's length as 8 bytes
/// big-endian, the path (UTF-8, relative, `/`-separated, no `.` or `..`
/// segments), the content's length the same way, the content, and one byte,
/// 1 for an executable file and 0 otherwise. Each entry is
/// `(path, content, executable)`.
pub fn content_digest<'a>(
    files: impl IntoIterator<Item = (&'a str, &'a [u8], bool)>,
) -> Result<String, String> {
    let mut records: Vec<(&str, &[u8], bool)> = files
        .into_iter()
        .filter(|(path, _, _)| {
            if matches!(*path, PROVENANCE_FILE | MODEL_FILE | OWNERSHIP_FILE) {
                return false;
            }
            !path
                .strip_prefix("src/")
                .and_then(|path| path.split_once('/'))
                .is_some_and(|(_, name)| matches!(name, PROVENANCE_FILE | MODEL_FILE))
        })
        .collect();
    for (path, _, _) in &records {
        if path.is_empty()
            || path.starts_with('/')
            || path.contains(['\\', ':'])
            || path
                .split('/')
                .any(|segment| matches!(segment, "" | "." | ".."))
        {
            return Err(format!(
                "{path:?} is not a relative, /-separated package path"
            ));
        }
    }
    records.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    if let Some(pair) = records.windows(2).find(|pair| pair[0].0 == pair[1].0) {
        return Err(format!("{} appears twice", pair[0].0));
    }
    let mut hasher = Sha256::new();
    hasher.update(CONTENT_LABEL.as_bytes());
    for (path, content, executable) in records {
        hasher.update((path.len() as u64).to_be_bytes());
        hasher.update(path.as_bytes());
        hasher.update((content.len() as u64).to_be_bytes());
        hasher.update(content);
        hasher.update([u8::from(executable)]);
    }
    Ok(format!(
        "{CONTENT_LABEL}:sha256:{}",
        hex(&hasher.finalize())
    ))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
