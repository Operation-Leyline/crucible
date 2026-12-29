//! The compatibility guard (decision 47d) and declared migrations
//! (decisions 51-54a): a package against the snapshot of its last
//! release. A breaking change compiles only when the migration from that
//! release declares it, and each declared step must match a change that
//! happened, so the migration and the model cannot drift apart.

mod chain;
mod enums;
mod steps;
mod versions;

pub use versions::{Checked, Versions, check_in, versions, versions_in};

use std::collections::{BTreeMap, BTreeSet};

use crucible_ir::ShapeId;
use crucible_ir::ir::{Hook, Operation, RetypeBy, Service, Shape, VersionStep};
use crucible_policy::{Config, Finding, Renames, Severity};

use crate::ast::{Decl, Doc, Dotted, Ident, Migration, RequireHow, Step, StepKind};
use crate::compile::{Compiled, FileDiagnostic, Package};
use crate::diagnostic::Diagnostic;

use chain::{chain, dropped};
use steps::operations_reaching;

/// What the guard found for one package.
#[derive(Debug, Clone)]
pub struct Guard {
    /// The frozen release's version: its directory's name.
    pub version: String,
    /// Breaking changes no migration declares, as the checker reports them;
    /// excepted and `off` findings are left out.
    pub undeclared: Vec<Finding>,
    /// How many findings the migration declared.
    pub declared: usize,
    /// Problems with the migration itself, each at its step.
    pub problems: Vec<FileDiagnostic>,
}

impl Guard {
    /// Whether the guard fails the build.
    pub fn has_errors(&self) -> bool {
        self.undeclared
            .iter()
            .any(|finding| finding.severity == Severity::Error)
            || self.problems.iter().any(|item| item.diagnostic.is_error())
    }

    /// Every undeclared finding and problem, one per line, for a build log.
    pub fn render(&self, compiled: &Compiled) -> String {
        let mut out = String::new();
        for finding in &self.undeclared {
            let severity = if finding.severity == Severity::Error {
                "error"
            } else {
                "warning"
            };
            out.push_str(&format!(
                "{severity}[{}] {}: {}\n",
                finding.rule, finding.shape, finding.message
            ));
        }
        if !self.undeclared.is_empty() {
            out.push_str(&format!(
                "declare these in `migration \"<new version>\" from \"{}\" {{ .. }}`, or freeze a new baseline\n",
                self.version
            ));
        }
        out.push_str(&render(&self.problems, compiled));
        out
    }
}

/// Each diagnostic as a build log shows it, at its line of its file.
fn render(items: &[FileDiagnostic], compiled: &Compiled) -> String {
    let mut out = String::new();
    for item in items {
        match item.file.and_then(|index| compiled.files.get(index)) {
            Some(file) => out.push_str(&item.diagnostic.render(
                &file.path,
                &file.text,
                &crate::span::LineIndex::new(&file.text),
            )),
            // A problem with the package, not with a line of it.
            None => {
                let severity = if item.diagnostic.is_error() {
                    "error"
                } else {
                    "warning"
                };
                out.push_str(&format!("{severity}: {}\n", item.diagnostic.message));
            }
        }
    }
    out
}

/// The guard for `compiled`, a package that compiled, when its manifest
/// names a baseline. `Err` explains why the baseline does not load.
pub fn guard(
    package: &Package,
    compiled: &Compiled,
    own: usize,
    config: &Config,
) -> Option<Result<Guard, String>> {
    guard_in(package, compiled, own, config, &crate::Releases::default())
}

/// [`guard`], reading frozen releases through `releases`, which a build
/// shares with [`versions_in`] and an editor keeps across compiles.
/// [`check_in`] runs both on one chain of releases.
pub fn guard_in(
    package: &Package,
    compiled: &Compiled,
    own: usize,
    config: &Config,
    releases: &crate::Releases,
) -> Option<Result<Guard, String>> {
    let links = chain(package, compiled, own, releases);
    guard_with(package, compiled, own, config, releases, &links)
}

/// The guard, given the chain [`chain`] loaded, whose first link starts at
/// the baseline: it is not read again.
fn guard_with(
    package: &Package,
    compiled: &Compiled,
    own: usize,
    config: &Config,
    releases: &crate::Releases,
    links: &Result<Vec<Link<'_>>, String>,
) -> Option<Result<Guard, String>> {
    let service = compiled.service.as_ref()?;
    let baseline = package.baseline.as_deref()?;
    // `releases/<version>.json`: the release's name is its file's stem.
    let version = baseline
        .file_stem()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let loaded = links.as_ref().ok().and_then(|links| {
        links
            .first()
            .filter(|link| link.migration.from.value == version)
            .map(|link| std::sync::Arc::clone(&link.old))
    });
    let old = match loaded.map_or_else(|| releases.load(baseline), Ok) {
        Ok(old) => old,
        Err(problem) => return Some(Err(problem)),
    };
    let mut problems = Vec::new();
    // A release is named by its service's version, so migrations can name it.
    if old.version != version {
        problems.push(FileDiagnostic {
            file: None,
            diagnostic: Diagnostic::new(
                crate::span::Span::default(),
                format!(
                    "the baseline is frozen as \"{version}\" but its service declares version \"{}\"; name the release file after the version",
                    old.version
                ),
            ),
        });
    }

    // The migration from the baseline's version declares this release's
    // breaking changes; older ones are history the runtime still serves.
    let mut from_baseline = Vec::new();
    for (file, parsed) in compiled.parsed.iter().enumerate().take(own) {
        for item in &parsed.file.items {
            if let Decl::Migration(migration) = &item.decl
                && migration.from.value == version
            {
                from_baseline.push((file, migration));
            }
        }
    }
    let mut covers = Vec::new();
    // Each enum value change no step declares, by enum, for its finding.
    let mut unexplained = BTreeMap::new();
    // An operation a migration drops without `remove operation` is refused
    // at the migration, or not served at older releases when an exception
    // accepts the drop, in every migration of the chain: the diff below
    // sees only the newest. A chain that does not load is `versions`' to
    // report.
    if let Ok(links) = links {
        for link in links {
            for drop in dropped(link, service, config) {
                // The refusal at the migration says what the undeclared
                // finding would.
                if !drop.excepted && link.migration.from.value == version {
                    covers.push(Cover::exact(drop.operation, &["compatibility.operation"]));
                }
                problems.push(FileDiagnostic {
                    file: Some(link.file),
                    diagnostic: drop.diagnostic,
                });
            }
        }
    }
    // A member the migration renames is compared with its new self, so the
    // rename declares its name and nothing else about it.
    let mut renames = Renames::new();
    if let Some(((file, migration), rest)) = from_baseline.split_first() {
        for (other, extra) in rest {
            problems.push(FileDiagnostic {
                file: Some(*other),
                diagnostic: Diagnostic::new(
                    extra.from.span,
                    format!("a second migration from \"{version}\"; one release has one migration"),
                ),
            });
        }
        let context = Context::new(&compiled.namespace, &old, service, migration);
        renames = context.renames.clone();
        unexplained = context.unexplained.clone();
        for step in &migration.steps {
            match context.checked_step(&step.kind) {
                Ok(mut cover) => covers.append(&mut cover),
                Err(diagnostics) => {
                    problems.extend(diagnostics.into_iter().map(|diagnostic| FileDiagnostic {
                        file: Some(*file),
                        diagnostic,
                    }))
                }
            }
        }
        covers.extend(context.pagination_covers());
        check_versions(migration, *file, &mut problems);
        if migration.version.value != service.version {
            problems.push(FileDiagnostic {
                file: Some(*file),
                diagnostic: Diagnostic::new(
                    migration.version.span,
                    format!(
                        "the migration from \"{version}\" serves the next release, which is the service's version \"{}\"",
                        service.version
                    ),
                ),
            });
        }
    } else if service.version != old.version {
        // A release with no migration would drop out of the chain of
        // releases the server serves, and its clients, which name it, with
        // it. One that breaks nothing declares an empty migration.
        problems.push(FileDiagnostic {
            file: None,
            diagnostic: Diagnostic::new(
                crate::span::Span::default(),
                format!(
                    "the service's version is \"{}\" but no migration comes from the baseline \"{version}\"; declare `migration \"{}\" from \"{version}\" {{}}`, empty when nothing breaks",
                    service.version, service.version
                ),
            ),
        });
    }

    let retypes = covers
        .iter()
        .filter_map(|cover| match &cover.at {
            At::HookedRetype { old, new } => Some((old.clone(), new.clone())),
            _ => None,
        })
        .collect();
    let report = crucible_policy::diff_migrated(&old, service, config, &renames, &retypes);
    let mut undeclared = Vec::new();
    let mut declared = 0;
    // A role or scope value an earlier release retired, reused now: every
    // frozen release counts, supported or not, since a binding stored
    // under the value outlives its release. No step declares it.
    match releases.all(baseline.parent().unwrap_or(baseline)) {
        Ok(frozen) => {
            let frozen: Vec<&Service> = frozen.iter().map(|release| &**release).collect();
            for finding in crucible_policy::reused_values(&frozen, &old, service, config).findings {
                if finding.exception.is_none() && finding.severity != Severity::Off {
                    undeclared.push(finding);
                }
            }
        }
        Err(problem) => problems.push(FileDiagnostic {
            file: None,
            diagnostic: Diagnostic::new(crate::span::Span::default(), problem),
        }),
    }
    for finding in report.findings {
        if finding.exception.is_some() || finding.severity == Severity::Off {
            continue;
        }
        let covered = finding
            .shape
            .parse::<ShapeId>()
            .is_ok_and(|id| covers.iter().any(|cover| cover.covers(&id, &finding.rule)));
        if covered {
            declared += 1;
        } else {
            let mut finding = finding;
            if finding.rule == "compatibility.enum"
                && let Some(values) = finding
                    .shape
                    .parse::<ShapeId>()
                    .ok()
                    .and_then(|id| unexplained.get(&id))
            {
                finding.message = format!(
                    "{}; no step declares: {}",
                    finding.message,
                    values.join(", ")
                );
            }
            undeclared.push(finding);
        }
    }
    Some(Ok(Guard {
        version,
        undeclared,
        declared,
        problems,
    }))
}

/// A migration's versions must name the release it serves.
fn check_versions(migration: &Migration, file: usize, problems: &mut Vec<FileDiagnostic>) {
    if migration.version.value.trim().is_empty() || migration.version.value == migration.from.value
    {
        problems.push(FileDiagnostic {
            file: Some(file),
            diagnostic: Diagnostic::new(
                migration.version.span,
                "a migration names the new version it serves, different from the one it comes from",
            ),
        });
    }
}

/// What a declared step accounts for among the checker's findings: the
/// kinds of change it declares, at the shapes it names. A `move` accounts
/// for the route it moved, never for another break on the same operation.
#[derive(Debug, Clone)]
struct Cover {
    at: At,
    /// The compatibility rules the step declares; `ANY` for the general
    /// steps (`reshape`, `remove operation`) that may change anything there.
    rules: &'static [&'static str],
}

#[derive(Debug, Clone)]
enum At {
    /// This shape or member, exactly.
    Exact(ShapeId),
    /// A retype hook covers the older member, tracking its current name for the diff.
    HookedRetype { old: ShapeId, new: ShapeId },
    /// Anything in this shape, its members included.
    Within(ShapeId),
}

/// The general steps declare any change within what they name.
const ANY: &[&str] = &[];
/// A rename changes a member's name, which only generated code sees: the
/// checker compares the renamed member with its new self, so any other
/// change to it needs its own step.
const RENAME: &[&str] = &["compatibility.sdk"];
const REQUIRE: &[&str] = &[
    "compatibility.required",
    "compatibility.nullability",
    "compatibility.default",
    "compatibility.sdk",
];
const ENUM_VALUE: &[&str] = &["compatibility.enum", "compatibility.sdk"];
const PAGINATION: &[&str] = &["compatibility.pagination"];
const ERROR: &[&str] = &["compatibility.error", "compatibility.sdk"];
const ROUTE: &[&str] = &["compatibility.http"];
/// A retype's change of where its member travels: an operation's payload
/// or header encoding, and the member moving between the body and the
/// payload, which the checker sees as one member gone and one added.
const REBINDING: &[&str] = &["compatibility.bindings"];
const MOVED: &[&str] = &["compatibility.member", "compatibility.required"];
/// A move whose member's requiredness or default changed with it: the
/// added member's `compatibility.required` stays undeclared.
const MOVED_ONLY: &[&str] = &["compatibility.member"];
/// A removed role or scope whose symbol went with it: its stored bindings
/// and its constant.
const REMOVED: &[&str] = &[
    "compatibility.role",
    "compatibility.scope",
    "compatibility.sdk",
];
/// A removed role or scope whose symbol is kept under another value: its
/// stored bindings only. The constant now sends the new value, an SDK
/// break of its own.
const REMOVED_VALUE: &[&str] = &["compatibility.role", "compatibility.scope"];
/// A narrowed role: what its holders lose. A widening is a warning the
/// step does not need to declare, and the role's SDK constant is untouched.
const NARROW: &[&str] = &["compatibility.role"];
const RETYPE: &[&str] = &[
    "compatibility.type",
    "compatibility.constraints",
    "compatibility.timestamp",
    "compatibility.sdk",
];

impl Cover {
    fn exact(id: ShapeId, rules: &'static [&'static str]) -> Self {
        Self {
            at: At::Exact(id),
            rules,
        }
    }

    fn within(id: ShapeId, rules: &'static [&'static str]) -> Self {
        Self {
            at: At::Within(id),
            rules,
        }
    }

    fn covers(&self, id: &ShapeId, rule: &str) -> bool {
        let place = match &self.at {
            At::Exact(covered) | At::HookedRetype { old: covered, .. } => covered == id,
            At::Within(root) => &id.root() == root,
        };
        place && (self.rules.is_empty() || self.rules.contains(&rule))
    }
}

struct Context<'a> {
    namespace: &'a str,
    old: &'a Service,
    new: &'a Service,
    /// How messages name `old` and `new`: the baseline and the current
    /// model, as the guard compares them, or the releases of an older
    /// migration, frozen or as the current model sees them.
    older: String,
    newer: String,
    /// The migration's renames that name a member of both releases.
    renames: Renames,
    /// The members the migration retypes, as the current model names them.
    retyped: BTreeSet<(ShapeId, String)>,
    /// What the migration's renames and additions of enum values leave
    /// ambiguous, at the step that does it ([`Context::enum_changes`]).
    enum_problems: Vec<(crate::span::Span, String)>,
    /// For each enum those steps change, the values whose removal or
    /// addition no step declares: its `compatibility.enum` finding stands,
    /// naming them. An enum missing here is wholly explained.
    unexplained: BTreeMap<ShapeId, Vec<String>>,
}

/// One enum's value changes a migration declares: its renamed values
/// (older name, newer name) and its added ones (value, downgrade), each at
/// its step.
#[derive(Default)]
struct EnumChanges {
    old: Option<ShapeId>,
    renames: Vec<(String, String, crate::span::Span)>,
    adds: Vec<(String, String, crate::span::Span)>,
}

/// Where a dotted path points: a shape, or a member of one.
struct Target {
    shape: ShapeId,
    member: Option<String>,
}

fn error(span: crate::span::Span, message: String) -> Diagnostic {
    Diagnostic::new(span, message)
}

fn operation<'s>(service: &'s Service, name: &str) -> Option<&'s Operation> {
    service.operations.iter().find(|op| op.name() == name)
}

impl<'a> Context<'a> {
    fn new(namespace: &'a str, old: &'a Service, new: &'a Service, migration: &Migration) -> Self {
        let mut context = Self {
            namespace,
            old,
            new,
            older: "the baseline".to_owned(),
            newer: "the current model".to_owned(),
            renames: Renames::new(),
            retyped: BTreeSet::new(),
            enum_problems: Vec::new(),
            unexplained: BTreeMap::new(),
        };
        for step in &migration.steps {
            if let StepKind::Retype { path, .. } = &step.kind
                && let Some(Target {
                    shape,
                    member: Some(member),
                }) = context.resolve(context.new, path)
            {
                context.retyped.insert((shape, member));
            }
            if let StepKind::Rename { path, to } = &step.kind
                && let Ok((old, new)) = context.both(path)
                && let Some(from) = old.member
                && context.has_member(context.old, &old.shape, &from)
                && context.has_member(context.new, &new.shape, &to.name)
            {
                context
                    .renames
                    .insert((old.shape, from), (new.shape, to.name.clone()));
            }
        }
        context.enum_changes(migration);
        context
    }

    /// The context with `old` and `new` named `older` and `newer` in its
    /// messages.
    fn labels(mut self, older: String, newer: String) -> Self {
        self.older = older;
        self.newer = newer;
        self
    }

    /// The baseline's name for `member` of `shape`: the one a rename in
    /// this migration gave it, else its own.
    fn old_name<'m>(&'m self, shape: &ShapeId, member: &'m str) -> &'m str {
        self.renames
            .iter()
            .find(|(_, (new, to))| new == shape && to == member)
            .map_or(member, |((_, from), _)| from.as_str())
    }

    /// What a rename in this migration calls the baseline's `member`.
    fn renamed(&self, shape: &ShapeId, member: &str) -> Option<&str> {
        self.renames
            .get(&(shape.clone(), member.to_owned()))
            .map(|(_, to)| to.as_str())
    }

    fn id(&self, name: &str) -> ShapeId {
        ShapeId::new(self.namespace, name)
    }

    /// The shape `name` in `service`: the package's own, else an imported
    /// one, such as `crucible.errors#ValidationException`.
    fn named(&self, service: &Service, name: &str) -> ShapeId {
        let own = self.id(name);
        if service.shapes.contains_key(&own) {
            return own;
        }
        service
            .shapes
            .keys()
            .find(|id| id.name() == name)
            .cloned()
            .unwrap_or(own)
    }

    /// `Shape`, `Shape.member`, `Op.input`, `Op.output.member`, resolved in
    /// `service`: operations' inputs and outputs are their structures.
    fn resolve(&self, service: &Service, path: &Dotted) -> Option<Target> {
        let parts: Vec<&str> = path.parts.iter().map(|p| p.name.as_str()).collect();
        let (shape, rest) = match parts.as_slice() {
            [op, side @ ("input" | "output"), rest @ ..] => {
                let operation = operation(service, op)?;
                let shape = if *side == "input" {
                    operation.input.clone()?
                } else {
                    operation.output.clone()?
                };
                (shape, rest)
            }
            [shape, rest @ ..] => (self.id(shape), rest),
            [] => return None,
        };
        match rest {
            [] => Some(Target {
                shape,
                member: None,
            }),
            [member] => Some(Target {
                shape,
                member: Some((*member).to_owned()),
            }),
            _ => None,
        }
    }

    fn members<'s>(&self, service: &'s Service, shape: &ShapeId) -> Option<Vec<&'s str>> {
        Some(match service.shapes.get(shape)? {
            Shape::Structure(s) | Shape::Union(s) => {
                s.members.iter().map(|m| m.name.as_str()).collect()
            }
            Shape::Enum(e) => e.values.iter().map(|v| v.name.as_str()).collect(),
            Shape::IntEnum(e) => e.values.iter().map(|v| v.name.as_str()).collect(),
            _ => Vec::new(),
        })
    }

    fn has_member(&self, service: &Service, shape: &ShapeId, member: &str) -> bool {
        self.members(service, shape)
            .is_some_and(|members| members.contains(&member))
    }
}

/// `text` with its first letter capitalized, to start a message.
fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

fn dotted(path: &Dotted) -> String {
    path.parts
        .iter()
        .map(|part: &Ident| part.name.as_str())
        .collect::<Vec<_>>()
        .join(".")
}

fn is_date(text: &str) -> bool {
    let parts: Vec<&str> = text.split('-').collect();
    let [y, m, d] = parts.as_slice() else {
        return false;
    };
    if y.len() != 4
        || m.len() != 2
        || d.len() != 2
        || !parts.iter().all(|p| p.bytes().all(|b| b.is_ascii_digit()))
    {
        return false;
    }
    // A date that exists: the `Sunset` header carries it.
    let (year, month, day): (u32, u32, u32) = (
        y.parse().unwrap_or(0),
        m.parse().unwrap_or(0),
        d.parse().unwrap_or(0),
    );
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=days).contains(&day)
}

/// One migration of the chain, with the two releases it joins.
struct Link<'c> {
    /// The source file that declares it.
    file: usize,
    migration: &'c Migration,
    doc: Option<&'c Doc>,
    /// Its `from` release, frozen.
    old: std::sync::Arc<Service>,
    /// The release it serves, frozen; `None` for the current model.
    newer: Option<std::sync::Arc<Service>>,
}

impl Link<'_> {
    /// The release the migration serves, given the current model.
    fn newer<'s>(&'s self, current: &'s Service) -> &'s Service {
        self.newer.as_deref().unwrap_or(current)
    }
}

/// An operation a migration drops without `remove operation`.
struct Dropped {
    operation: ShapeId,
    /// A `compatibility.operation` exception in the manifest accepts it.
    excepted: bool,
    /// At the migration's `from`: an error, or a warning when excepted.
    diagnostic: Diagnostic,
}

/// A `///` comment's text, as the IR keeps documentation.
fn doc_text(doc: Option<&Doc>) -> Option<String> {
    doc.map(|doc| doc.text.clone())
}

impl Context<'_> {
    /// A step, checked, then lowered with its paths resolved, both its
    /// sides and its documentation; or every problem the check found.
    fn lower(&self, step: &Step) -> Result<VersionStep, Vec<Diagnostic>> {
        let docs = doc_text(step.doc.as_ref());
        let step = &step.kind;
        self.checked_step(step)?;
        let first = |path: &Dotted| {
            path.parts
                .first()
                .map_or("", |p| p.name.as_str())
                .to_owned()
        };
        let op_id =
            |name: &str, service: &Service| operation(service, name).map(|op| op.id.clone());
        Ok(match step {
            StepKind::Rename { path, to } => {
                let (old, new) = self.both(path).map_err(|problem| vec![problem])?;
                VersionStep::Rename {
                    old: old.shape,
                    new: new.shape,
                    from: old.member.unwrap_or_default(),
                    to: to.name.clone(),
                    docs,
                }
            }
            StepKind::Require { path, how } => {
                let (old, new) = self.both(path).map_err(|problem| vec![problem])?;
                let member = new.member.clone().unwrap_or_default();
                // Empty when the member kept its name.
                let from = match self.old_name(&new.shape, &member) {
                    was if was == member => String::new(),
                    was => was.to_owned(),
                };
                match how {
                    RequireHow::Default(value) => {
                        let (default, _) = self.require_default(&new, value);
                        let Some(Shape::Structure(owner)) = self.new.shapes.get(&new.shape) else {
                            unreachable!("a checked requirement targets a structure member")
                        };
                        let target = owner.member(&member).expect("a checked requirement member");
                        // Model literals accept epoch seconds and model member
                        // names; conversions inject protocol document values.
                        let default = self.new.wire_example(target, &default, None);
                        VersionStep::Require {
                            old: old.shape,
                            new: new.shape,
                            member,
                            from,
                            default,
                            docs,
                        }
                    }
                    RequireHow::Hook(hook) => VersionStep::Hooked {
                        kind: "require".into(),
                        // `Op.input.m` or `Shape.m`: every operation it reaches.
                        operations: operations_reaching(self.new, &new.shape),
                        hook: Hook::Require {
                            old: old.shape,
                            new: new.shape,
                            member,
                            from,
                        },
                        is_async: hook.is_async,
                        docs,
                    },
                }
            }
            StepKind::Add {
                path,
                name: Some(error),
                downgrade,
                mapping,
            } => VersionStep::AddError {
                operation: op_id(&first(path), self.new).unwrap_or_else(|| self.id(&first(path))),
                // The errors the step checked: the operation's own, by name.
                error: operation(self.new, &first(path))
                    .and_then(|op| op.errors.iter().find(|e| e.name() == error.name))
                    .cloned()
                    .unwrap_or_else(|| self.named(self.new, &error.name)),
                downgrade: operation(self.old, &first(path))
                    .and_then(|op| op.errors.iter().find(|e| e.name() == downgrade.name))
                    .cloned()
                    .unwrap_or_else(|| self.named(self.old, &downgrade.name)),
                members: mapping
                    .iter()
                    .map(|(old, new)| (old.name.clone(), new.name.clone()))
                    .collect(),
                docs,
            },
            StepKind::Add {
                path,
                name: None,
                downgrade,
                ..
            } => {
                let (old, new) = self.both(path).map_err(|problem| vec![problem])?;
                VersionStep::AddEnumValue {
                    old: old.shape,
                    new: new.shape,
                    value: new.member.unwrap_or_default(),
                    downgrade: downgrade.name.clone(),
                    docs,
                }
            }
            StepKind::Move { operation, .. } => {
                let older = self::operation(self.old, &operation.name)
                    .expect("a checked move names an operation of the baseline");
                VersionStep::Move {
                    operation: op_id(&operation.name, self.new)
                        .unwrap_or_else(|| self.id(&operation.name)),
                    old_method: older.method.clone(),
                    old_uri: older.uri.clone(),
                    docs,
                }
            }
            StepKind::Reshape {
                path,
                members,
                into,
                hook,
            } => {
                let (old, new) = self.both(path).map_err(|problem| vec![problem])?;
                VersionStep::Hooked {
                    kind: "reshape".into(),
                    operations: operations_reaching(self.new, &new.shape),
                    hook: Hook::Reshape {
                        old: old.shape,
                        new: new.shape,
                        members: members.iter().map(|member| member.name.clone()).collect(),
                        into: into.name.clone(),
                    },
                    is_async: hook.is_async,
                    docs,
                }
            }
            StepKind::Retype { path, hook, .. } => {
                let (old, new) = self.both(path).map_err(|problem| vec![problem])?;
                let member = new.member.clone().unwrap_or_default();
                // Empty when the member kept its name.
                let from = match self.old_name(&new.shape, &member) {
                    was if was == member => String::new(),
                    was => was.to_owned(),
                };
                VersionStep::Hooked {
                    kind: "retype".into(),
                    operations: operations_reaching(self.new, &new.shape),
                    hook: Hook::Retype {
                        member,
                        from,
                        old: old.shape,
                        new: new.shape,
                        by: match hook {
                            Some(_) => RetypeBy::Hook,
                            None => RetypeBy::Conversion,
                        },
                    },
                    is_async: hook.is_some_and(|hook| hook.is_async),
                    docs,
                }
            }
            StepKind::RemoveOperation(name) => {
                let operation = op_id(&name.name, self.old).unwrap_or_else(|| self.id(&name.name));
                VersionStep::Hooked {
                    kind: "remove operation".into(),
                    operations: vec![operation.clone()],
                    hook: Hook::RemoveOperation { operation },
                    // A handler may always do I/O.
                    is_async: true,
                    docs,
                }
            }
            StepKind::Behavior(path) => VersionStep::Behavior {
                operation: op_id(&first(path), self.new).unwrap_or_else(|| self.id(&first(path))),
                name: path
                    .parts
                    .get(1)
                    .map_or_else(String::new, |p| p.name.clone()),
                docs,
            },
            // Declarations of what changed in authorization, which no
            // version of the API converts.
            StepKind::RemoveRole(_)
            | StepKind::RemoveScope(_)
            | StepKind::NarrowRole(_)
            | StepKind::Sunset(_) => unreachable!("handled by the caller"),
        })
    }
}
