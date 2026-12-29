use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crucible_lang::package::check_manifest_with_overlays;
use crucible_lang::{Package, SourceFile, compile, is_package};
use lsp_server::{Message, Notification};
use lsp_types::notification::{Notification as _, PublishDiagnostics};
use lsp_types::{
    Diagnostic, DiagnosticSeverity, DiagnosticTag, PublishDiagnosticsParams, Range, Url,
};

use super::{Error, Kind, Server, Unit, clean, normalize};
use crate::analysis::{self, Index};
use crate::lines::Lines;
use crate::{actions, policy};

impl Server {
    fn open_in(&self, unit: &Path) -> Vec<Url> {
        self.documents
            .iter()
            .filter(|(_, document)| document.unit.as_deref() == Some(unit))
            .map(|(uri, _)| uri.clone())
            .collect()
    }

    pub(super) fn recompile(&mut self, unit: &Path) -> Result<(), Error> {
        let open = self.open_in(unit);
        let models_open = open
            .iter()
            .any(|uri| self.documents[uri].kind == Kind::Model);
        // A package stays compiled with nothing open while it is still a
        // package; a lone file only while it is open.
        let keep = models_open || (self.packages.iter().any(|p| p == unit) && is_package(unit));
        if !keep {
            self.units.remove(unit);
        } else {
            let compiled = self.compile_unit(unit, &open);
            self.units.insert(unit.to_path_buf(), compiled);
        }
        for uri in open {
            let diagnostics = match self.documents[&uri].kind {
                Kind::Model => self.diagnostics(&uri),
                Kind::Manifest => self.manifest_diagnostics(&uri),
            };
            self.publish(uri, diagnostics)?;
        }
        Ok(())
    }

    fn compile_unit(&self, key: &Path, open: &[Url]) -> Unit {
        // Read from the directory as spelled on disk, so the locations sent
        // back to the editor keep their case.
        let unit = self.spelling.get(key).map_or(key, PathBuf::as_path);
        let standalone = !unit.is_dir();
        let models: Vec<&Url> = open
            .iter()
            .filter(|uri| self.documents[*uri].kind == Kind::Model)
            .collect();
        let manifest = open
            .iter()
            .find(|uri| self.documents[*uri].kind == Kind::Manifest)
            .map(|uri| self.documents[uri].text.as_str());
        let overlays: Vec<SourceFile> = models
            .iter()
            .filter_map(|uri| {
                let document = &self.documents[*uri];
                Some(SourceFile {
                    path: document.path.as_ref()?.display().to_string(),
                    text: document.text.clone(),
                })
            })
            .collect();
        let loaded = if standalone {
            let document = &self.documents[models[0]];
            Ok(Package::new(
                "local",
                vec![SourceFile {
                    path: unit.display().to_string(),
                    text: document.text.clone(),
                }],
            ))
        } else {
            let disk_manifest;
            let text = match manifest {
                Some(text) => Ok(text),
                None => {
                    disk_manifest = std::fs::read_to_string(unit.join("crucible.toml"));
                    disk_manifest.as_deref().map_err(|error| {
                        format!(
                            "cannot read {}: {error}",
                            unit.join("crucible.toml").display()
                        )
                    })
                }
            };
            text.and_then(|text| {
                crucible_lang::package::load_package_with_overlays(unit, text, &overlays)
            })
        };
        let (package, load_error) = match loaded {
            Ok(package) => (package, None),
            // Still check the open files on their own, so a broken manifest
            // does not hide every other problem.
            Err(error) => {
                let files = models
                    .iter()
                    .map(|uri| {
                        let document = &self.documents[*uri];
                        SourceFile {
                            path: document
                                .path
                                .as_ref()
                                .map_or_else(|| uri.to_string(), |path| path.display().to_string()),
                            text: document.text.clone(),
                        }
                    })
                    .collect();
                (Package::new("local", files), Some(error))
            }
        };
        let own = package.files.len();
        let compiled = compile(&package, None);
        let index = Index::new(&compiled.parsed);
        let mut usages: HashMap<String, usize> = HashMap::new();
        for (parsed, file) in compiled.parsed.iter().zip(&compiled.files).take(own) {
            for (name, count) in analysis::reference_counts(parsed, &file.text, &index) {
                *usages.entry(name).or_default() += count;
            }
        }
        // The policy the build applies: the package manifest's, or one above
        // it. A policy that does not parse shows in the manifest instead.
        let policy_dir = if standalone {
            unit.parent()
        } else {
            Some(unit)
        };
        let config = policy_dir
            .and_then(|dir| policy::source(dir, manifest))
            .and_then(|text| crucible_policy::Config::parse(&text).ok());
        let mut policy = config
            .as_ref()
            .map(|config| policy::findings(&compiled, own, config))
            .unwrap_or_default();
        // The compatibility guard, against the frozen baseline, and the
        // older releases, each projected and checked, as the build applies
        // them. Both read the frozen releases this server keeps.
        let mut baseline_notes = Vec::new();
        let config = config.unwrap_or_default();
        let checked = self.checked(key, &package, &compiled, own, &config);
        match checked.guard {
            None => {}
            Some(Err(problem)) => baseline_notes.push((true, problem)),
            Some(Ok(guard)) => {
                let (placed, unplaced) = policy::compatibility(&compiled, own, guard);
                policy.extend(placed);
                baseline_notes.extend(unplaced);
            }
        }
        let (placed, unplaced) = policy::versions(&checked.versions, own);
        policy.extend(placed);
        // A release that does not load stops the guard and the chain alike.
        for note in unplaced {
            if !baseline_notes.contains(&note) {
                baseline_notes.push(note);
            }
        }
        Unit {
            compiled,
            index,
            own,
            standalone: standalone || load_error.is_some(),
            load_error,
            usages,
            policy,
            baseline_notes,
        }
    }

    /// The guard and the older releases for a unit, as the build checks
    /// them, from the last check when nothing it reads changed: the
    /// compiled sources and the IR they lowered to (which settles what a
    /// manifest's naming changes), the policy, and the content of every
    /// file of the releases directory. The projections are an IR transform
    /// and a diff per release, which an unchanged unit need not repeat.
    fn checked(
        &self,
        key: &Path,
        package: &crucible_lang::Package,
        compiled: &crucible_lang::Compiled,
        own: usize,
        config: &crucible_policy::Config,
    ) -> crucible_lang::Checked {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for file in &compiled.files {
            file.path.hash(&mut hasher);
            file.text.hash(&mut hasher);
        }
        // The lowered model, whole: what a source text alone does not
        // settle, such as the manifest's `[model.naming]`, shows here.
        match &compiled.service {
            Some(service) => serde_json::to_string(service).ok().hash(&mut hasher),
            None => None::<String>.hash(&mut hasher),
        }
        format!("{config:?}").hash(&mut hasher);
        package.baseline.hash(&mut hasher);
        // Every release by its content, as `Releases` reads it: a release
        // rewritten at the same size and time is a different release.
        if let Some(dir) = package.baseline.as_deref().and_then(Path::parent) {
            let mut entries: Vec<(PathBuf, Option<Vec<u8>>)> = std::fs::read_dir(dir)
                .into_iter()
                .flatten()
                .flatten()
                .map(|entry| {
                    let path = entry.path();
                    let content = std::fs::read(&path).ok();
                    (path, content)
                })
                .collect();
            entries.sort();
            entries.hash(&mut hasher);
        }
        let digest = hasher.finish();
        if let Some((known, checked)) = self.checks.borrow().get(key)
            && *known == digest
        {
            return checked.clone();
        }
        let checked = crucible_lang::check_in(package, compiled, own, config, &self.releases);
        self.checks
            .borrow_mut()
            .insert(key.to_path_buf(), (digest, checked.clone()));
        checked
    }

    /// The file index of an open document within its unit's compilation.
    fn file_of(&self, uri: &Url) -> Option<(&Unit, Option<usize>)> {
        let document = self.documents.get(uri)?;
        let unit = self.units.get(document.unit.as_ref()?)?;
        let index = match document.path.as_deref() {
            Some(path) => {
                let key = normalize(path);
                unit.compiled.files[..unit.own]
                    .iter()
                    .position(|file| normalize(Path::new(&file.path)) == key)
            }
            // An untitled buffer is the only file of its standalone unit.
            None if unit.standalone => Some(0),
            None => None,
        };
        Some((unit, index))
    }

    fn is_open(&self, path: &str) -> bool {
        let key = normalize(Path::new(path));
        self.documents
            .values()
            .any(|open| open.path.as_deref().map(normalize) == Some(key.clone()))
    }

    /// The URI of a file in a compilation: the open document's own URI when it
    /// is open, so the editor recognises it.
    pub(super) fn uri_of(&self, unit: &Unit, file: usize, fallback: &Url) -> Option<Url> {
        let path = &unit.compiled.files[file].path;
        if unit.standalone && file == 0 && !self.is_open(path) {
            return Some(fallback.clone());
        }
        let key = normalize(Path::new(path));
        if let Some(uri) = self.documents.iter().find_map(|(uri, document)| {
            (document.path.as_deref().map(normalize) == Some(key.clone())).then(|| uri.clone())
        }) {
            return Some(uri);
        }
        Url::from_file_path(clean(Path::new(path))).ok()
    }

    pub(super) fn diagnostics(&self, uri: &Url) -> Vec<Diagnostic> {
        let Some(document) = self.documents.get(uri) else {
            return Vec::new();
        };
        let Some((unit, own_index)) = self.file_of(uri) else {
            return Vec::new();
        };
        let lines = Lines::new(&document.text);
        let top = lines.first_line();
        let mut out = Vec::new();
        if let Some(load_error) = &unit.load_error {
            out.push(error(top, load_error.clone()));
        }
        for item in &unit.compiled.diagnostics {
            let diagnostic = &item.diagnostic;
            match item.file {
                Some(file) if Some(file) == own_index => out.push(at_severity(
                    lines.range(diagnostic.span.start, diagnostic.span.end),
                    diagnostic.message.clone(),
                    diagnostic.severity,
                )),
                // A problem in another file of the package (an import
                // included) still fails the build: show where it is, unless
                // that file is open and shows it itself.
                Some(file) => {
                    let other = &unit.compiled.files[file];
                    // Only errors elsewhere fail the build; warnings show in
                    // their own file when it is open.
                    if !diagnostic.is_error() || (file < unit.own && self.is_open(&other.path)) {
                        continue;
                    }
                    let (line, column) = crucible_lang::LineIndex::new(&other.text)
                        .line_col(&other.text, diagnostic.span.start);
                    let name = Path::new(&other.path)
                        .file_name()
                        .map_or(other.path.clone(), |name| {
                            name.to_string_lossy().into_owned()
                        });
                    out.push(error(
                        top,
                        format!("{name}:{line}:{column}: {}", diagnostic.message),
                    ));
                }
                None if unit.standalone => {}
                None => out.push(at_severity(
                    top,
                    diagnostic.message.clone(),
                    diagnostic.severity,
                )),
            }
        }
        for finding in &unit.policy {
            if Some(finding.file) != own_index {
                continue;
            }
            out.push(Diagnostic {
                range: lines.range(finding.start, finding.end),
                severity: Some(if finding.error {
                    DiagnosticSeverity::ERROR
                } else {
                    DiagnosticSeverity::WARNING
                }),
                code: Some(lsp_types::NumberOrString::String(finding.rule.clone())),
                source: Some("crucible policy".into()),
                message: finding.message.clone(),
                data: finding
                    .rename
                    .as_ref()
                    .map(|name| serde_json::json!({ "rename": name })),
                ..Default::default()
            });
        }
        out
    }

    pub(super) fn manifest_diagnostics(&self, uri: &Url) -> Vec<Diagnostic> {
        let Some(document) = self.documents.get(uri) else {
            return Vec::new();
        };
        let Some(dir) = document.path.as_deref().and_then(Path::parent) else {
            return Vec::new();
        };
        let lines = Lines::new(&document.text);
        let overlays: Vec<SourceFile> = self
            .documents
            .values()
            .filter(|open| {
                open.kind == Kind::Model && document.unit.is_some() && open.unit == document.unit
            })
            .filter_map(|open| {
                Some(SourceFile {
                    path: open.path.as_ref()?.display().to_string(),
                    text: open.text.clone(),
                })
            })
            .collect();
        let mut out: Vec<Diagnostic> = check_manifest_with_overlays(dir, &document.text, &overlays)
            .into_iter()
            .map(|diagnostic| {
                at_severity(
                    lines.range(diagnostic.span.start, diagnostic.span.end),
                    diagnostic.message,
                    diagnostic.severity,
                )
            })
            .collect();
        // The policy beside [model], or a policy-only file: the same checks
        // the build applies, at the value they are about.
        if crucible_policy::Config::declares_policy(&document.text)
            && let Err(problem) = crucible_policy::Config::parse_located(&document.text)
        {
            let range = problem.span.map_or(lines.first_line(), |span| {
                lines.range(span.start as u32, span.end as u32)
            });
            // TOML syntax errors are already reported by the manifest check.
            if !out.iter().any(|existing| existing.range == range) {
                out.push(error(range, problem.message));
            }
        }
        // What the baseline guard could not place in a model file.
        let unit = document.unit.as_ref().and_then(|unit| self.units.get(unit));
        if let Some(unit) = unit.filter(|unit| !unit.baseline_notes.is_empty()) {
            let at = document
                .text
                .find("[model.baseline]")
                .map_or(lines.first_line(), |start| {
                    lines.range(start as u32, (start + "[model.baseline]".len()) as u32)
                });
            for (is_error, message) in &unit.baseline_notes {
                out.push(Diagnostic {
                    severity: Some(if *is_error {
                        DiagnosticSeverity::ERROR
                    } else {
                        DiagnosticSeverity::WARNING
                    }),
                    ..error(at, message.clone())
                });
            }
        }
        out
    }

    pub(super) fn publish(&self, uri: Url, diagnostics: Vec<Diagnostic>) -> Result<(), Error> {
        let params = PublishDiagnosticsParams {
            uri,
            diagnostics,
            version: None,
        };
        self.send(Message::Notification(Notification::new(
            PublishDiagnostics::METHOD.to_owned(),
            params,
        )))
    }
}

fn at_severity(range: Range, message: String, severity: crucible_lang::Severity) -> Diagnostic {
    Diagnostic {
        severity: Some(match severity {
            crucible_lang::Severity::Error => DiagnosticSeverity::ERROR,
            crucible_lang::Severity::Warning => DiagnosticSeverity::WARNING,
            crucible_lang::Severity::Advice => DiagnosticSeverity::INFORMATION,
            _ => DiagnosticSeverity::WARNING,
        }),
        // An editor strikes the deprecated `public` through.
        tags: actions::deprecated_public(&message).then(|| vec![DiagnosticTag::DEPRECATED]),
        ..error(range, message)
    }
}

pub(super) fn error(range: Range, message: String) -> Diagnostic {
    Diagnostic {
        range,
        severity: Some(DiagnosticSeverity::ERROR),
        source: Some("crucible".into()),
        message,
        ..Default::default()
    }
}
