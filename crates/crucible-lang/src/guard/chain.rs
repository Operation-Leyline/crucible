use std::collections::BTreeSet;

use crucible_ir::ir::Service;
use crucible_policy::Config;

use super::{Dropped, Link};
use crate::ast::{Decl, Doc, Migration, StepKind};
use crate::compile::{Compiled, Package};
use crate::diagnostic::Diagnostic;

/// The chain of migrations back from the service's version, newest first,
/// each `from` a release frozen beside the baseline
/// (`releases/<version>.json`).
pub(super) fn chain<'c>(
    package: &Package,
    compiled: &'c Compiled,
    own: usize,
    loaded: &crate::Releases,
) -> Result<Vec<Link<'c>>, String> {
    let (Some(service), Some(baseline)) = (&compiled.service, &package.baseline) else {
        return Ok(Vec::new());
    };
    let releases = baseline.parent().unwrap_or(baseline);
    let migrations: Vec<(usize, &Migration, Option<&Doc>)> = compiled
        .parsed
        .iter()
        .take(own)
        .enumerate()
        .flat_map(|(file, parsed)| parsed.file.items.iter().map(move |item| (file, item)))
        .filter_map(|(file, item)| match &item.decl {
            Decl::Migration(migration) => Some((file, migration, item.doc.as_ref())),
            _ => None,
        })
        .collect();
    let mut out = Vec::new();
    let mut newer: Option<std::sync::Arc<Service>> = None;
    let mut seen = BTreeSet::new();
    while let Some(&(file, migration, doc)) = migrations.iter().find(|(_, migration, _)| {
        migration.version.value == newer.as_deref().unwrap_or(service).version
    }) {
        let name = migration.from.value.clone();
        if !seen.insert(name.clone()) {
            return Err(format!("the migrations from \"{name}\" form a cycle"));
        }
        let path = releases.join(crate::release::file_name(&name)?);
        if !path.is_file() {
            return Err(format!(
                "release \"{name}\", which the migration to \"{}\" comes from, is not frozen at {}; freeze it with `crucible freeze` (`--from <git ref>` for a past release)",
                migration.version.value,
                path.display()
            ));
        }
        let old = loaded.load(&path)?;
        // The chain follows releases by name: a release frozen under another
        // version's name would serve one version's contract as another's.
        if old.version != name {
            return Err(format!(
                "the frozen release {} declares version \"{}\"; its file must be named for it",
                path.display(),
                old.version
            ));
        }
        let next = Some(std::sync::Arc::clone(&old));
        out.push(Link {
            file,
            migration,
            doc,
            old,
            newer: std::mem::replace(&mut newer, next),
        });
    }
    Ok(out)
}

/// The operations `link`'s `from` release has, which the release it serves
/// does not, and which no `remove operation` step keeps serving. Nothing
/// would answer them at `from` and before, so each is refused unless the
/// manifest excepts `compatibility.operation` for it: then the older
/// releases stop serving it, which a warning says (decision 70). The
/// manifest's exceptions apply to every migration, as frozen releases do
/// not record them (decision 68); its settings do not.
pub(super) fn dropped(link: &Link, current: &Service, config: &Config) -> Vec<Dropped> {
    let removed: BTreeSet<&str> = link
        .migration
        .steps
        .iter()
        .filter_map(|step| match &step.kind {
            StepKind::RemoveOperation(name) => Some(name.name.as_str()),
            _ => None,
        })
        .collect();
    let (from, to) = (&link.migration.from, &link.migration.version.value);
    link.old
        .operations
        .iter()
        .filter(|old| {
            !link
                .newer(current)
                .operations
                .iter()
                .any(|op| op.id == old.id)
        })
        .filter(|old| !removed.contains(old.name()))
        .map(|old| {
            let (name, id) = (old.name(), old.id.to_string());
            let excepted = config
                .exceptions
                .iter()
                .any(|exception| exception.rule == "compatibility.operation" && exception.shape == id);
            let diagnostic = if excepted {
                Diagnostic::warning(
                    from.span,
                    format!(
                        "{name} is not in \"{to}\" and this migration has no `remove operation {name}`; under the exception for `compatibility.operation`, \"{}\" and the releases before it no longer serve it",
                        from.value
                    ),
                )
            } else {
                Diagnostic::new(
                    from.span,
                    format!(
                        "{name} is not in \"{to}\" and this migration has no `remove operation {name}`, so nothing would serve it at \"{}\"; declare `remove operation {name}` and its handler, or except `compatibility.operation` for {id} to stop serving it there and before",
                        from.value
                    ),
                )
            };
            Dropped {
                operation: old.id.clone(),
                excepted,
                diagnostic,
            }
        })
        .collect()
}
