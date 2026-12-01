//! What a generated package records about where it came from
//! (docs/sdk-packaging.md, "Provenance"): `crucible.json` (schema 2) and
//! `crucible-model.json`, the model as the package's audience sees it.
//! Rust, TypeScript and Python packages carry both; other languages keep their
//! schema-1 `crucible.json` until their metadata lands.

use std::sync::OnceLock;

use crucible_ir::Audience;
use crucible_ir::ir::Service;

use crate::File;
use crate::sdk::Language;

use crucible_codegen_common::provenance::{CHANGE_LOG, records};
pub use crucible_codegen_common::provenance::{
    CONTENT_LABEL, MODEL_FILE, OWNERSHIP_FILE, PROVENANCE_FILE, SCHEMA_VERSION, Source, Stamp,
    content_digest,
};
pub(crate) use crucible_codegen_common::provenance::{Package, hex};
/// How much a change moves an SDK.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ChangeKind {
    Patch,
    Additive,
    Breaking,
}

/// One entry of `sdk-changes.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub id: u64,
    pub languages: Vec<String>,
    pub kind: ChangeKind,
    pub summary: String,
}

/// The change log embedded in this generator, ordered by `id`.
pub fn changes() -> &'static [Change] {
    static CHANGES: OnceLock<Vec<Change>> = OnceLock::new();
    CHANGES.get_or_init(|| {
        parse_changes(CHANGE_LOG).unwrap_or_else(|error| panic!("sdk-changes.toml: {error}"))
    })
}

/// The highest change `id` this generator embeds, which `crucible.json`
/// records as `generatorChanges`.
pub fn generator_changes() -> u64 {
    crucible_codegen_common::provenance::change_counter()
}

/// The strongest recorded change for an SDK since its last release.
pub fn generator_change_kind(
    language: Language,
    previous: Option<u64>,
) -> Result<ChangeKind, String> {
    change_kind_since(changes(), language, previous)
}

fn change_kind_since(
    changes: &[Change],
    language: Language,
    previous: Option<u64>,
) -> Result<ChangeKind, String> {
    let previous =
        previous.ok_or_else(|| "the last release has no generatorChanges counter".to_owned())?;
    let current = changes.last().map_or(0, |change| change.id);
    if previous > current {
        return Err(format!(
            "the last release records generatorChanges {previous}, newer than this generator's {current}"
        ));
    }
    Ok(changes
        .iter()
        .filter(|change| change.id > previous)
        .filter(|change| {
            change
                .languages
                .iter()
                .any(|name| name == "*" || name == language.name())
        })
        .map(|change| change.kind)
        .max()
        .unwrap_or(ChangeKind::Patch))
}

/// Reads a change log with consecutive IDs starting at 0. Each entry names
/// the affected client languages (or `*` for all) and describes the change.
pub fn parse_changes(text: &str) -> Result<Vec<Change>, String> {
    let table: toml::Table = text.parse().map_err(|error| format!("{error}"))?;
    if let Some(key) = table.keys().find(|key| *key != "change") {
        return Err(format!("unknown key `{key}`"));
    }
    let entries = match table.get("change") {
        Some(toml::Value::Array(entries)) => entries,
        _ => return Err("no [[change]] entries".into()),
    };
    let mut changes = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let at = |message: String| format!("change {index}: {message}");
        let entry = entry.as_table().ok_or_else(|| at("not a table".into()))?;
        if let Some(key) = entry
            .keys()
            .find(|key| !matches!(key.as_str(), "id" | "languages" | "kind" | "summary"))
        {
            return Err(at(format!("unknown key `{key}`")));
        }
        let id = entry
            .get("id")
            .and_then(toml::Value::as_integer)
            .and_then(|id| u64::try_from(id).ok())
            .ok_or_else(|| at("`id` must be a non-negative integer".into()))?;
        if id != index as u64 {
            return Err(at(format!(
                "`id` is {id}; ids start at 0 and increase by one"
            )));
        }
        let languages = entry
            .get("languages")
            .and_then(toml::Value::as_array)
            .ok_or_else(|| at("`languages` must be an array".into()))?
            .iter()
            .map(|language| {
                language
                    .as_str()
                    .filter(|name| *name == "*" || Language::parse(name).is_some())
                    .map(str::to_owned)
                    .ok_or_else(|| at(format!("{language} is not a client language")))
            })
            .collect::<Result<Vec<_>, _>>()?;
        if languages.is_empty() {
            return Err(at("`languages` is empty".into()));
        }
        let kind = match entry.get("kind").and_then(toml::Value::as_str) {
            Some("breaking") => ChangeKind::Breaking,
            Some("additive") => ChangeKind::Additive,
            Some("patch") => ChangeKind::Patch,
            _ => {
                return Err(at(
                    "`kind` must be \"breaking\", \"additive\" or \"patch\"".into()
                ));
            }
        };
        let summary = entry
            .get("summary")
            .and_then(toml::Value::as_str)
            .filter(|summary| !summary.trim().is_empty())
            .ok_or_else(|| at("`summary` must say what changed".into()))?
            .to_owned();
        changes.push(Change {
            id,
            languages,
            kind,
            summary,
        });
    }
    Ok(changes)
}

/// Records the change log counter at the package root, where release
/// channels read it. Packages with schema-2 provenance already carry it.
pub fn record_release_changes(files: &mut Vec<File>) -> Result<(), String> {
    if let Some(file) = files.iter_mut().find(|file| file.path == PROVENANCE_FILE) {
        let mut record: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(&file.contents)
                .map_err(|error| format!("invalid {PROVENANCE_FILE}: {error}"))?;
        if !record.contains_key("generatorChanges") {
            record.insert("generatorChanges".into(), generator_changes().into());
            file.contents = format!(
                "{}\n",
                serde_json::to_string_pretty(&record).expect("provenance serializes")
            );
        }
    } else {
        files.push(File {
            path: PROVENANCE_FILE.into(),
            contents: format!("{{\n  \"generatorChanges\": {}\n}}\n", generator_changes()),
        });
    }
    Ok(())
}

/// Adds `crucible.json` and `crucible-model.json` to a generated package,
/// after digesting what the generator emitted.
pub(crate) fn stamp(
    files: &mut Vec<File>,
    service: &Service,
    audience: Audience,
    package: &Package<'_>,
    stamp: &Stamp,
) -> Result<(), String> {
    if let Some(file) = files
        .iter()
        .find(|file| matches!(file.path.as_str(), PROVENANCE_FILE | MODEL_FILE))
    {
        return Err(format!(
            "the generator emitted {}, which provenance owns",
            file.path
        ));
    }
    let files_to_digest = files
        .iter()
        .map(|file| (file.path.as_str(), file.contents.as_bytes(), false));
    let records = records(
        service,
        audience,
        package,
        stamp,
        crucible_revision::recorded_revision(),
        files_to_digest,
    )?;
    files.extend(records.map(|(path, contents)| File {
        path: path.into(),
        contents,
    }));
    Ok(())
}

/// The content digest of generated files, which are never executable.
pub fn files_digest(files: &[File]) -> Result<String, String> {
    content_digest(
        files
            .iter()
            .map(|file| (file.path.as_str(), file.contents.as_bytes(), false)),
    )
}

/// The generated files' digest using the SDK language's provenance format.
pub fn sdk_files_digest(language: Language, files: &[File]) -> Result<String, String> {
    crucible_codegen_common::provenance::package_content_digest(
        language.name(),
        files
            .iter()
            .map(|file| (file.path.as_str(), file.contents.as_bytes(), false)),
    )
}

#[cfg(test)]
mod tests {
    use super::{changes, content_digest, generator_changes, parse_changes};
    use sha2::{Digest, Sha256};

    #[test]
    fn the_embedded_change_log_is_well_formed_and_starts_at_zero() {
        assert_eq!(changes()[0].id, 0);
        assert_eq!(generator_changes(), changes().len() as u64 - 1);
    }

    #[test]
    fn change_logs_refuse_gaps_unknown_languages_and_kinds() {
        let entry = |id: u64, language: &str, kind: &str| {
            format!(
                "[[change]]\nid = {id}\nlanguages = [\"{language}\"]\nkind = \"{kind}\"\nsummary = \"x\"\n"
            )
        };
        assert!(parse_changes(&(entry(0, "rust", "patch") + &entry(1, "ts", "breaking"))).is_ok());
        assert!(parse_changes(&(entry(0, "rust", "patch") + &entry(2, "ts", "patch"))).is_err());
        assert!(parse_changes(&entry(1, "rust", "patch")).is_err());
        assert!(parse_changes(&entry(0, "cobol", "patch")).is_err());
        assert!(parse_changes(&entry(0, "rust", "major")).is_err());
        assert!(parse_changes("").is_err());
    }

    #[test]
    fn generator_kinds_use_the_strongest_matching_entry_after_the_last_counter() {
        use super::{ChangeKind, Language, change_kind_since};
        let changes = parse_changes(
            r#"
[[change]]
id = 0
languages = ["*"]
kind = "patch"
summary = "start"

[[change]]
id = 1
languages = ["rust"]
kind = "breaking"
summary = "Rust break"

[[change]]
id = 2
languages = ["ts"]
kind = "additive"
summary = "TypeScript addition"

[[change]]
id = 3
languages = ["*"]
kind = "additive"
summary = "common addition"

[[change]]
id = 4
languages = ["*"]
kind = "patch"
summary = "common fix"
"#,
        )
        .unwrap();
        for (language, previous, expected) in [
            (Language::Rust, Some(0), ChangeKind::Breaking),
            (Language::Rust, Some(1), ChangeKind::Additive),
            (Language::Ts, Some(0), ChangeKind::Additive),
            (Language::Ts, Some(2), ChangeKind::Additive),
            (Language::Ts, Some(3), ChangeKind::Patch),
            (Language::Ts, Some(4), ChangeKind::Patch),
        ] {
            assert_eq!(
                change_kind_since(&changes, language, previous),
                Ok(expected)
            );
        }
        assert!(change_kind_since(&changes, Language::Rust, None).is_err());
        assert!(change_kind_since(&changes, Language::Rust, Some(5)).is_err());
    }

    #[test]
    fn release_changes_add_root_metadata_beside_nested_provenance() {
        use super::{File, PROVENANCE_FILE, record_release_changes};

        let nested = File {
            path: "src/weather/crucible.json".into(),
            contents: r#"{"generator":"crucible-codegen-python"}"#.into(),
        };
        let mut files = vec![nested.clone()];
        let digest = super::files_digest(&files).unwrap();
        record_release_changes(&mut files).unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].path, nested.path);
        assert_eq!(files[0].contents, nested.contents);
        assert_eq!(files[1].path, PROVENANCE_FILE);
        let root: serde_json::Value = serde_json::from_str(&files[1].contents).unwrap();
        assert_eq!(root["generatorChanges"], generator_changes());
        assert_eq!(super::files_digest(&files).unwrap(), digest);

        let contents = files[1].contents.clone();
        record_release_changes(&mut files).unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(files[1].contents, contents);
    }

    /// The format, spelled out: a reader in another language must agree.
    #[test]
    fn the_content_digest_is_the_documented_byte_format() {
        let mut expected = Sha256::new();
        expected.update(b"crucible-content-1");
        for (path, content, executable) in [("a/b.txt", &b"x\n"[..], 0u8), ("c", b"", 1)] {
            expected.update((path.len() as u64).to_be_bytes());
            expected.update(path);
            expected.update((content.len() as u64).to_be_bytes());
            expected.update(content);
            expected.update([executable]);
        }
        let expected = format!(
            "crucible-content-1:sha256:{}",
            super::hex(&expected.finalize())
        );
        let digest = content_digest([("c", &b""[..], true), ("a/b.txt", b"x\n", false)]).unwrap();
        assert_eq!(digest, expected);
    }

    #[test]
    fn the_content_digest_ignores_order_and_provenance_but_not_bytes() {
        let a = content_digest([("x", &b"1"[..], false), ("y", b"2", false)]).unwrap();
        let b = content_digest([
            ("y", &b"2"[..], false),
            ("crucible.json", b"{}", false),
            ("x", b"1", false),
            ("crucible-model.json", b"{}", false),
            (".crucible", b"[]", false),
        ])
        .unwrap();
        assert_eq!(a, b);
        assert_ne!(
            a,
            content_digest([("x", &b"1\r\n"[..], false), ("y", b"2", false)]).unwrap()
        );
        assert_ne!(
            a,
            content_digest([("x", &b"1"[..], true), ("y", b"2", false)]).unwrap()
        );
        // Lengths delimit records: moving a byte between path and content changes it.
        assert_ne!(
            content_digest([("ab", &b"c"[..], false)]).unwrap(),
            content_digest([("a", &b"bc"[..], false)]).unwrap()
        );
    }

    #[test]
    fn the_content_digest_refuses_unportable_paths() {
        for path in ["/abs", "a/../b", "./a", "a//b", "a\\b", "C:x", ""] {
            assert!(content_digest([(path, &b""[..], false)]).is_err(), "{path}");
        }
        assert!(content_digest([("a", &b""[..], false), ("a", b"", false)]).is_err());
    }
}
