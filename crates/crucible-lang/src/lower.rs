//! Lowering a parsed package to `ir::Service`.
//!
//! Lowering settles the semantics the generators share (bindings, effective
//! constraints, timestamp formats, error envelopes). While it works it
//! records standard facts as raw traits in the prelude namespace
//! (`crucible.api#http`, [`builtin`]); the finished IR keeps only project
//! metadata in its raw `traits` maps, because every generator reads typed
//! fields (decision 63).
//!
//! Constructs the compiler cannot lower yet are diagnostics, never skipped.

use std::collections::{BTreeMap, BTreeSet};

use crucible_ir::decimal::Decimal;
use crucible_ir::ir::{
    Constraints, DocNotes, McpTool, Member as IrMember, Mutability, Sender, Service, Shape,
    SimpleKind, TimestampFormat, Traits,
};
use crucible_ir::{Feature, FeatureUse, Protocol, ShapeId};
use serde_json::{Map as JsonMap, Number, Value as Json};

use crate::Parsed;
use crate::ast::{
    Body, Decl, Doc, Ident, Item, Key, Member, NumLit, Operation, ResourceEntry, ResourceEntryKind,
    Value,
};
use crate::compile::{FileDiagnostic, Location, Naming, Package, SourceMap};
use crate::diagnostic::Diagnostic;
use crate::span::Span;

mod annotations;
mod bindings;
mod channels;
mod constraints;
mod doc_links;
mod members;
mod operations;
mod permissions;
mod resource_checks;
mod resources;
mod roles;
mod service;
mod shapes;

/// `namespaces[i]` is the namespace of `parsed[i]`: the package's own, or a
/// bundled import's.
pub(crate) struct Lowered {
    pub service: Option<Service>,
    pub source_map: SourceMap,
    pub diagnostics: Vec<FileDiagnostic>,
    /// Types named outside any shape's members: metadata values and resource
    /// entries. Rules count them as referenced.
    pub named_types: BTreeSet<ShapeId>,
    /// Members a role template added to an operation.
    pub template_members: BTreeSet<ShapeId>,
}

pub(crate) fn lower(
    package: &Package,
    parsed: &[Parsed],
    namespaces: &[String],
    service: Option<&str>,
) -> Lowered {
    // Role templates complete the templated operations; the template members
    // themselves are lowered where they are written (`templates`).
    let (completed, template_problems) =
        crate::templates::apply(&package.namespace, parsed, namespaces);
    let parsed = completed.as_slice();
    let template_extras = crate::templates::extras(&package.namespace, parsed, namespaces);
    let mut lowerer = Lowerer {
        ns: &package.namespace,
        naming: &package.naming,
        decls: BTreeMap::new(),
        bodies: BTreeMap::new(),
        rejected_bodies: Vec::new(),
        diagnostics: template_problems,
        source_map: SourceMap::new(),
        protocol: Protocol::CrucibleJson,
        template_extras,
        template_members: BTreeSet::new(),
        restating: None,
        service_name: String::new(),
        shapes: BTreeMap::new(),
        meta_shapes: BTreeMap::new(),
        export_candidates: BTreeMap::new(),
        visiting: BTreeSet::new(),
        pending: BTreeMap::new(),
        requirements: BTreeSet::new(),
        http_inputs: BTreeSet::new(),
        http_outputs: BTreeSet::new(),
        unplaced: BTreeMap::new(),
        named_types: BTreeSet::new(),
        declared_permissions: BTreeMap::new(),
        permissions: BTreeMap::new(),
        permission_facts: crucible_ir::validate::PermissionFacts::default(),
        service_findings: Vec::new(),
        unlowered_requirements: BTreeSet::new(),
        not_found: None,
        permission_sites: BTreeMap::new(),
        requirement_sites: BTreeMap::new(),
        carried: BTreeMap::new(),
        resource_notes: BTreeMap::new(),
        doc_link_sites: BTreeSet::new(),
        migration_link_sites: BTreeSet::new(),
        own_files: package.files.len(),
        releases: package
            .baseline
            .as_deref()
            .and_then(std::path::Path::parent)
            .map(std::path::Path::to_path_buf),
        rule_names: BTreeSet::new(),
        role_sites: BTreeMap::new(),
    };
    lowerer.collect(parsed, namespaces);
    lowerer.check_resources();
    lowerer.check_lifecycle();
    lowerer.check_restated_resources();
    lowerer.check_metadata();
    let service = lowerer.service(service, &package.exports);
    // A template member lowered for each operation of its role reports a
    // problem once, where it is written.
    let mut said = BTreeSet::new();
    lowerer.diagnostics.retain(|item| {
        said.insert((
            item.file,
            item.diagnostic.span.start,
            item.diagnostic.span.end,
            item.diagnostic.message.clone(),
            item.diagnostic.severity,
        ))
    });
    Lowered {
        service,
        source_map: lowerer.source_map,
        diagnostics: lowerer.diagnostics,
        named_types: lowerer.named_types,
        template_members: lowerer.template_members,
    }
}

/// A shape being lowered, as its referrers see it (`Lowerer::pending`).
#[derive(Clone)]
enum Pending {
    Structure,
    Union,
    List(Constraints),
    Map(Constraints),
}

const UNION_DEFAULT: &str = "a union has no default: it has no value until one arm is set";
const STRUCTURE_DEFAULT: &str = "a structure has no default; make the member optional";

#[derive(Clone, Copy)]
struct DeclRef<'a> {
    file: usize,
    item: &'a Item,
    /// The namespace of the package that declares it.
    ns: &'a str,
}

/// An operation's anonymous input or output body, lowered as a structure.
#[derive(Clone)]
struct BodySource<'a> {
    file: usize,
    operation: &'a Operation,
    body: &'a Body,
    /// The operation's URI labels: input members of these names bind to them.
    labels: Vec<String>,
}

/// A role template's bodies for one side of an operation, with the file
/// each is written in.
type TemplateBodies<'m> = &'m [(usize, &'m [Member])];

/// What a member is lowered inside of.
#[derive(Clone, Copy)]
struct MemberContext<'a> {
    owner: &'a ShapeId,
    /// The resource whose identifiers and properties `$name` may elide.
    resource: Option<&'a str>,
    /// The other resources of a `for A, B` view: what the view shows must be
    /// declared identically by each of them (`resource` is the first).
    also: &'a [&'a str],
    union: bool,
    /// URI labels, for an operation input: a member of that name binds to it.
    labels: &'a [String],
    /// Where the members travel, which decides the bindings they may carry.
    site: Site,
    /// The members come from an `include`, so a misplaced binding is the
    /// includer's doing as much as the member's.
    included: bool,
    /// The input of a collection operation (`creates`, `lists`,
    /// `on .. collection`), which cannot bind the resource's own
    /// identifiers (decision 32).
    collection: bool,
    /// The role of the operation whose input or output this is, while the
    /// members elide against that operation's resource.
    role: Option<&'a str>,
    /// The members are a `for` view's, wherever it is used: they are a
    /// representation of the resource (decisions 34d-34f).
    view: bool,
}

/// What a structure is on the wire.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Site {
    Input,
    Output,
    Error,
    /// A union: nested in a body, so never bound.
    Nested,
    /// A declared structure. Where a member uses it as its type it is nested
    /// and never bound; where it is only included, its members land in the
    /// includer and their bindings are judged there (decision 40). Which of
    /// the two it is is known only once the whole package is lowered, so
    /// its binding problems wait in `Lowerer::unplaced` until then.
    Structure,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Position {
    Service,
    Operation,
    /// A shape, named by its declaration keyword.
    Shape(&'static str),
    Member,
    EnumValue,
}

impl Position {
    fn target(self) -> &'static str {
        match self {
            Position::Service => "service",
            Position::Operation => "operation",
            Position::Shape(kind) => kind,
            Position::Member => "member",
            Position::EnumValue => "enum value",
        }
    }
}

/// What a declaration's annotations contribute.
#[derive(Default)]
struct Annotations {
    traits: Traits,
    notes: DocNotes,
    /// `@query` with its optional parameter name.
    query: Option<Option<String>>,
    header: Option<String>,
    payload: bool,
    token: bool,
    /// `@mutability(..)`: an explicit override of the derived mutability.
    mutability: Option<Mutability>,
    /// `@sender("Name", signature: member)` on an operation (decision 81).
    sender: Option<Sender>,
    mcp: Option<McpTool>,
}

/// A resource entry `$name` resolved to, and whether it is the resource's
/// own or an inherited identifier.
#[derive(Clone, Copy)]
struct EntryRef<'a> {
    file: usize,
    entry: &'a ResourceEntry,
    own: bool,
}

/// Whether `structure` is a `for` view that covers `resource`, as its first
/// or one of its other resources.
fn view_of(structure: &crate::ast::Structure, resource: &str) -> bool {
    structure
        .resource
        .iter()
        .chain(&structure.also)
        .any(|r| r.name == resource)
}

/// The fields in which two lowerings of one view member disagree, by name.
/// Documentation is the first resource's, so it is not compared.
fn member_differences(a: &IrMember, b: &IrMember) -> Vec<String> {
    fn fields(member: &IrMember) -> serde_json::Map<String, Json> {
        let mut member = member.clone();
        member.docs = None;
        member.traits.remove(&builtin("documentation"));
        match serde_json::to_value(member) {
            Ok(Json::Object(map)) => map,
            _ => serde_json::Map::new(),
        }
    }
    let (a, b) = (fields(a), fields(b));
    a.iter()
        .filter(|(key, value)| b.get(*key) != Some(*value))
        .map(|(key, _)| key.replace('_', " "))
        .collect()
}

/// A property's declared mutability (decision 34a); an identifier has
/// none. Combinations `check_resources` refuses lower as their first
/// keyword would.
fn entry_mutability(entry: &ResourceEntry) -> Option<Mutability> {
    if entry.kind == ResourceEntryKind::Id {
        return None;
    }
    let has = |word: &str| entry.modifiers.iter().any(|m| m.name == word);
    Some(
        match (has("readonly"), has("immutable"), has("writeonly")) {
            (true, _, _) => Mutability::Read,
            (false, true, true) => Mutability::Create,
            (false, true, false) => Mutability::CreateAndRead,
            (false, false, true) => Mutability::Write,
            (false, false, false) => Mutability::Full,
        },
    )
}

/// How the source declares a mutability on a property.
fn mutability_keyword(mutability: Mutability) -> &'static str {
    match mutability {
        Mutability::Full => "read-write (no keyword)",
        Mutability::Read => "`readonly`",
        Mutability::CreateAndRead => "`immutable`",
        Mutability::Write => "`writeonly`",
        Mutability::Create => "`immutable writeonly`",
    }
}

/// The `@mutability(..)` spelling of a mutability.
fn mutability_annotation(mutability: Mutability) -> &'static str {
    match mutability {
        Mutability::Full => "full",
        Mutability::Read => "read",
        Mutability::CreateAndRead => "createAndRead",
        Mutability::Write => "write",
        Mutability::Create => "create",
    }
}

/// The roles whose input writes the resource's state (decision 34a).
const WRITES: &[&str] = &["creates", "puts", "updates"];

/// The annotations that become a declaration's documentation notes.
const DOC_NOTES: &[&str] = &["deprecated", "since", "unstable", "externalDocs"];

/// Whether `url` may be an `@externalDocs` link: a web or mail address,
/// with no white space, control or bidirectional character that could end
/// a link, a line or a terminal paste in the documents that show it.
fn documentation_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    ["http://", "https://", "mailto:"]
        .iter()
        .any(|scheme| lower.len() > scheme.len() && lower.starts_with(scheme))
        && !url.chars().any(|c| {
            c.is_whitespace()
                || c.is_control()
                || matches!(
                    c,
                    '\u{200b}'..='\u{200f}'
                        | '\u{202a}'..='\u{202e}'
                        | '\u{2066}'..='\u{2069}'
                        | '\u{feff}'
                )
        })
}

#[derive(Default)]
struct ConstraintInfo {
    constraints: Constraints,
    traits: Traits,
    format: Option<TimestampFormat>,
    media_type: Option<String>,
}

const ROLES: &[&str] = &[
    "creates", "puts", "reads", "updates", "deletes", "lists", "on",
];

/// The roles a resource's lifecycle has one of each (decision 32).
const LIFECYCLE: &[&str] = &["creates", "puts", "reads", "updates", "deletes", "lists"];

/// A built-in type or a standard trait the lowering records while it works:
/// `builtin("String")` is `crucible.api#String`.
fn builtin(name: &str) -> ShapeId {
    ShapeId::prelude(name)
}

/// Built-in scalar type names and the prelude shape each one is.
fn prelude(word: &str) -> Option<(&'static str, SimpleKind)> {
    Some(match word {
        "string" => ("String", SimpleKind::String),
        "boolean" => ("Boolean", SimpleKind::Boolean),
        "byte" => ("Byte", SimpleKind::Byte),
        "short" => ("Short", SimpleKind::Short),
        "integer" => ("Integer", SimpleKind::Integer),
        "long" => ("Long", SimpleKind::Long),
        "float" => ("Float", SimpleKind::Float),
        "double" => ("Double", SimpleKind::Double),
        "bigInteger" => ("BigInteger", SimpleKind::BigInteger),
        "bigDecimal" => ("BigDecimal", SimpleKind::BigDecimal),
        "timestamp" => ("Timestamp", SimpleKind::Timestamp),
        "blob" => ("Blob", SimpleKind::Blob),
        "document" => ("Document", SimpleKind::Document),
        _ => return None,
    })
}

fn prelude_kind(name: &str) -> Option<SimpleKind> {
    [
        ("String", SimpleKind::String),
        ("Boolean", SimpleKind::Boolean),
        ("Byte", SimpleKind::Byte),
        ("Short", SimpleKind::Short),
        ("Integer", SimpleKind::Integer),
        ("Long", SimpleKind::Long),
        ("Float", SimpleKind::Float),
        ("Double", SimpleKind::Double),
        ("BigInteger", SimpleKind::BigInteger),
        ("BigDecimal", SimpleKind::BigDecimal),
        ("Timestamp", SimpleKind::Timestamp),
        ("Blob", SimpleKind::Blob),
        ("Document", SimpleKind::Document),
    ]
    .into_iter()
    .find_map(|(prelude, kind)| (prelude == name).then_some(kind))
}

fn decl_keyword(decl: &Decl) -> &'static str {
    match decl {
        Decl::Service(_) => "service",
        Decl::Protocol(_) => "protocol",
        Decl::Resource(_) => "resource",
        Decl::Operation(_) => "operation",
        Decl::Channel(_) => "channel",
        Decl::Template(_) => "template",
        Decl::Structure(_) => "structure",
        Decl::Union(_) => "union",
        Decl::Error(_) => "error",
        Decl::Enum(_) => "enum",
        Decl::Scalar(_) => "scalar",
        Decl::List(_) => "list",
        Decl::Map(_) => "map",
        Decl::Metadata(_) => "metadata",
        Decl::Rule(_) => "rule",
        Decl::Except(_) => "except",
        Decl::Migration(_) => "migration",
        Decl::Conversion(_) => "conversion",
        Decl::Scope(_) => "scope",
        Decl::Role(_) => "role",
    }
}

fn decl_name(decl: &Decl) -> Option<&Ident> {
    Some(match decl {
        Decl::Service(block) | Decl::Protocol(block) => &block.name,
        Decl::Resource(r) => &r.name,
        Decl::Operation(o) => &o.name,
        Decl::Channel(c) => &c.name,
        Decl::Structure(s) => &s.name,
        Decl::Union(u) => &u.name,
        Decl::Error(e) => &e.name,
        Decl::Enum(e) => &e.name,
        Decl::Scalar(s) => &s.name,
        Decl::List(l) => &l.name,
        Decl::Map(m) => &m.name,
        Decl::Metadata(m) => &m.name,
        Decl::Rule(r) => &r.name,
        Decl::Scope(s) => &s.name,
        Decl::Role(r) => &r.name,
        Decl::Template(_) | Decl::Except(_) | Decl::Migration(_) | Decl::Conversion(_) => {
            return None;
        }
    })
}

fn is_type(decl: &Decl) -> bool {
    matches!(
        decl,
        Decl::Structure(_)
            | Decl::Union(_)
            | Decl::Error(_)
            | Decl::Enum(_)
            | Decl::Scalar(_)
            | Decl::List(_)
            | Decl::Map(_)
    )
}

fn doc_text(doc: Option<&Doc>) -> Option<String> {
    doc.map(|doc| doc.text.clone())
}

#[derive(Clone)]
struct Lowerer<'a> {
    /// The members role templates add to operations, by operation and side.
    template_extras: crate::templates::Extras<'a>,
    /// The members they added, once lowered.
    template_members: BTreeSet<ShapeId>,
    /// While a template's members are added to an operation: where the
    /// operation is and the member names it wrote, so a template `include`
    /// that repeats one is blamed on the operation, not the template.
    restating: Option<(usize, Span, BTreeSet<String>)>,
    ns: &'a str,
    naming: &'a Naming,
    decls: BTreeMap<&'a str, DeclRef<'a>>,
    bodies: BTreeMap<ShapeId, BodySource<'a>>,
    /// Colliding bodies still need checking, without replacing the first
    /// body's shape, HTTP role, or source locations during editor recovery.
    rejected_bodies: Vec<(ShapeId, BodySource<'a>)>,
    diagnostics: Vec<FileDiagnostic>,
    source_map: SourceMap,
    protocol: Protocol,
    service_name: String,
    shapes: BTreeMap<ShapeId, Shape>,
    /// Metadata value types, lowered apart from the service's shapes.
    meta_shapes: BTreeMap<ShapeId, Shape>,
    export_candidates: BTreeMap<String, BTreeSet<ShapeId>>,
    visiting: BTreeSet<ShapeId>,
    /// What a member may need of a shape still being lowered: one it
    /// reaches again through its own members (recursion). A structure or
    /// union has no constraints to give; a list or map has its own.
    pending: BTreeMap<ShapeId, Pending>,
    requirements: BTreeSet<FeatureUse>,
    http_inputs: BTreeSet<ShapeId>,
    http_outputs: BTreeSet<ShapeId>,
    /// Binding problems found in declared structures, by structure: reported
    /// only for a structure something uses as a type (`Site::Structure`).
    unplaced: BTreeMap<ShapeId, Vec<FileDiagnostic>>,
    /// Types named outside any shape's members: metadata value types and
    /// resource identifier and property types.
    named_types: BTreeSet<ShapeId>,
    /// Every resource's permission entries, by resource, whether or not the
    /// service reaches it.
    declared_permissions: BTreeMap<ShapeId, crucible_ir::ir::ResourcePermissions>,
    /// The service's: its reachable resources' `declared_permissions`.
    permissions: BTreeMap<ShapeId, crucible_ir::ir::ResourcePermissions>,
    permission_facts: crucible_ir::validate::PermissionFacts,
    /// What the shared check found in the service, so the check of what it
    /// does not reach repeats none of it.
    service_findings: Vec<crucible_ir::validate::PermissionFinding>,
    /// Operations whose every requirement clause failed to lower: they are
    /// `Undeclared` in the IR, and not reported as declaring nothing.
    unlowered_requirements: BTreeSet<ShapeId>,
    /// The service's own not-found error (`notFound X`), which check 17
    /// attaches instead of `crucible.errors#NotFoundException`.
    not_found: Option<ShapeId>,
    /// Where resources, their permissions and `@permissionTypes` were
    /// declared, for the shared check's findings.
    permission_sites: BTreeMap<ShapeId, Location>,
    /// Each operation's clauses, by operation and index in its list.
    requirement_sites: BTreeMap<(ShapeId, usize), Location>,
    /// The resource entry each `$name` member carries, by the shape that
    /// owns the member, the member's lowered name and the resource (a `for
    /// A, B` view's member carries an entry of each): what
    /// `lower/resources.rs` assembles into the resources' bindings.
    carried: resources::Carried,
    /// Each resource's documentation notes, by name, lowered where the
    /// resource is checked so their problems are reported once.
    resource_notes: BTreeMap<String, DocNotes>,
    /// Every `[Name]` doc link the lowered documentation holds: its label,
    /// file and the label's span, resolved once every shape is lowered.
    doc_link_sites: BTreeSet<(String, usize, u32, u32)>,
    /// The doc links of migrations and their steps, as `doc_link_sites`,
    /// each with the release the migration comes from: such a link may name
    /// what that release had and the current model no longer does.
    migration_link_sites: BTreeSet<(String, usize, u32, u32, String)>,
    /// The directory of the frozen releases, beside the baseline.
    releases: Option<std::path::PathBuf>,
    /// How many of the files are the package's own, which come first: an
    /// imported package's migrations are its own compile's.
    own_files: usize,
    /// The package's and its imports' policy rules, which a doc link may
    /// name without linking anywhere.
    rule_names: BTreeSet<String>,
    /// Where the service's roles, scopes, their entries and names, and the
    /// enums they link were declared, for the shared role check's findings.
    role_sites: BTreeMap<crucible_ir::validate::RoleSite, Location>,
}

impl<'a> Lowerer<'a> {
    // ---- bookkeeping -------------------------------------------------------

    fn error(&mut self, file: usize, span: Span, message: impl Into<String>) {
        self.diagnostics.push(FileDiagnostic {
            file: Some(file),
            diagnostic: Diagnostic::new(span, message),
        });
    }

    fn warning(&mut self, file: usize, span: Span, message: impl Into<String>) {
        self.diagnostics.push(FileDiagnostic {
            file: Some(file),
            diagnostic: Diagnostic::warning(span, message),
        });
    }

    fn package_error(&mut self, message: impl Into<String>) {
        self.diagnostics.push(FileDiagnostic {
            file: None,
            diagnostic: Diagnostic::new(Span::default(), message),
        });
    }

    /// A diagnostic against an IR id, at the source that declared it: the
    /// member, else its shape, else the package.
    fn error_at(&mut self, id: &ShapeId, message: &str) {
        let location = self
            .source_map
            .get(id)
            .or_else(|| self.source_map.get(&id.root()))
            .copied();
        match location {
            Some(Location { file, span }) => self.error(file, span, message),
            None => self.package_error(format!("{id}: {message}")),
        }
    }

    /// A warning against an IR id, located as [`Self::error_at`] locates.
    fn warning_at(&mut self, id: &ShapeId, message: &str) {
        let location = self
            .source_map
            .get(id)
            .or_else(|| self.source_map.get(&id.root()))
            .copied();
        match location {
            Some(Location { file, span }) => self.warning(file, span, message),
            None => self.diagnostics.push(FileDiagnostic {
                file: None,
                diagnostic: Diagnostic::warning(Span::default(), format!("{id}: {message}")),
            }),
        }
    }

    fn id(&self, name: &str) -> ShapeId {
        ShapeId::new(self.ns, name)
    }

    /// The id of a declared name, in the namespace of the package that
    /// declares it (the package's own, or an import's).
    fn ref_id(&self, name: &str) -> ShapeId {
        match self.decls.get(name) {
            Some(decl) => ShapeId::new(decl.ns, name),
            None => self.id(name),
        }
    }

    /// Records where an IR shape, member or operation was declared.
    fn locate(&mut self, id: ShapeId, file: usize, span: Span) {
        self.source_map.insert(id, Location { file, span });
    }

    fn decl(&self, name: &str) -> Option<DeclRef<'a>> {
        self.decls.get(name).copied()
    }

    fn require(&mut self, shape: &ShapeId, feature: Feature, source: ShapeId) {
        self.requirements.insert(FeatureUse {
            feature,
            shape: shape.clone(),
            source,
        });
    }

    fn collect(&mut self, parsed: &'a [Parsed], namespaces: &'a [String]) {
        for (file, parsed) in parsed.iter().enumerate() {
            let ns = namespaces.get(file).map_or(self.ns, String::as_str);
            for item in &parsed.file.items {
                match &item.decl {
                    // Migrations are checked against the baseline by `guard`,
                    // but their documentation and their steps' link into the
                    // current model like any other (decision 80).
                    // An imported package's migrations describe its own
                    // releases, which its own compile checks them against.
                    Decl::Migration(_) if file >= self.own_files => continue,
                    Decl::Migration(migration) => {
                        let from = &migration.from.value;
                        self.migration_doc(file, item.doc.as_ref(), from);
                        for step in &migration.steps {
                            self.migration_doc(file, step.doc.as_ref(), from);
                        }
                        continue;
                    }
                    // Checked and run apart from the model (`crate::rules`).
                    Decl::Rule(rule) => {
                        self.rule_names.insert(rule.name.name.clone());
                        continue;
                    }
                    Decl::Except(_) => continue,
                    // Applied to the operations of its role (`crate::templates`).
                    Decl::Template(_) => continue,
                    Decl::Protocol(_) | Decl::Conversion(_) => {
                        let keyword = decl_keyword(&item.decl);
                        self.error(
                            file,
                            item.span,
                            format!(
                                "`{keyword}` declarations are not supported by the compiler yet"
                            ),
                        );
                        continue;
                    }
                    _ => {}
                }
                let Some(name) = decl_name(&item.decl) else {
                    continue;
                };
                if prelude(&name.name).is_some() {
                    self.error(
                        file,
                        name.span,
                        format!("`{}` is a built-in type and cannot be declared", name.name),
                    );
                    continue;
                }
                if name.name.contains('-') {
                    self.error(
                        file,
                        name.span,
                        format!(
                            "a name is an identifier: `{}` cannot contain `-`",
                            name.name
                        ),
                    );
                }
                if is_type(&item.decl) {
                    self.export_candidates
                        .entry(name.name.clone())
                        .or_default()
                        .insert(ShapeId::new(ns, &name.name));
                }
                if let Some(previous) = self.decls.get(name.name.as_str()).copied() {
                    let kind = decl_keyword(&previous.item.decl);
                    if previous.ns == ns {
                        self.error(
                            file,
                            name.span,
                            format!(
                                "`{}` is already declared as {} {kind}",
                                name.name,
                                article(kind)
                            ),
                        );
                    } else {
                        // The package's own files come first, so `previous` is
                        // the package's declaration and this one the import's:
                        // report it where the author can rename it.
                        let span =
                            decl_name(&previous.item.decl).map_or(previous.item.span, |n| n.span);
                        self.error(
                            previous.file,
                            span,
                            format!(
                                "`{}` is also declared in the imported package {ns}; rename it",
                                name.name
                            ),
                        );
                    }
                    continue;
                }
                self.decls.insert(&name.name, DeclRef { file, item, ns });
            }
        }
    }

    // ---- names and values --------------------------------------------------

    /// The type a name refers to, if it is one; [`Self::resolve_type`] reports
    /// when it is not, this does not.
    fn type_id(&self, name: &str) -> Option<ShapeId> {
        match prelude(name) {
            Some((prelude, _)) => Some(builtin(prelude)),
            None => self
                .decl(name)
                .filter(|decl| is_type(&decl.item.decl))
                .map(|_| self.ref_id(name)),
        }
    }

    fn resolve_type(&mut self, file: usize, name: &Ident) -> Option<ShapeId> {
        if let Some((prelude, _)) = prelude(&name.name) {
            return Some(builtin(prelude));
        }
        match self.decl(&name.name) {
            Some(decl) if is_type(&decl.item.decl) => Some(self.ref_id(&name.name)),
            Some(decl) => {
                let kind = decl_keyword(&decl.item.decl);
                self.error(
                    file,
                    name.span,
                    format!("`{}` is a {kind}, not a type", name.name),
                );
                None
            }
            None => {
                self.error(file, name.span, format!("unknown type `{}`", name.name));
                None
            }
        }
    }

    fn number(&mut self, file: usize, literal: &NumLit) -> Option<Number> {
        match serde_json::from_str::<Number>(&literal.text) {
            // Downstream every number is compared exactly; an exponent past
            // what a decimal holds could only be skipped there.
            Ok(number) if Decimal::parse(&number).is_none() => {
                self.error(
                    file,
                    literal.span,
                    format!(
                        "`{}` is out of range: its exponent is too large",
                        literal.text
                    ),
                );
                None
            }
            Ok(number) => Some(number),
            Err(_) => {
                self.error(
                    file,
                    literal.span,
                    format!("`{}` is not a valid number", literal.text),
                );
                None
            }
        }
    }

    fn json(&mut self, file: usize, value: &Value) -> Json {
        match value {
            Value::Str(s) => Json::String(s.value.clone()),
            Value::Number(n) => self.number(file, n).map_or(Json::Null, Json::Number),
            Value::Ident(ident) => match ident.name.as_str() {
                "true" => Json::Bool(true),
                "false" => Json::Bool(false),
                "null" => Json::Null,
                name => Json::String(name.to_owned()),
            },
            Value::List(items, _) => {
                Json::Array(items.iter().map(|v| self.json(file, v)).collect())
            }
            Value::Object(fields, _) => {
                let mut map = JsonMap::new();
                for field in fields {
                    let (key, span) = match &field.key {
                        Key::Name(name) => (name.name.clone(), name.span),
                        Key::Text(text) => (text.value.clone(), text.span),
                    };
                    let value = self.json(file, &field.value);
                    if map.insert(key.clone(), value).is_some() {
                        self.error(file, span, format!("`{key}` is given twice"));
                    }
                }
                Json::Object(map)
            }
        }
    }
}

/// `a` or `an` before a declaration keyword: `an error`, `a structure`.
fn article(word: &str) -> &'static str {
    if word.starts_with(['a', 'e', 'i', 'o', 'u']) {
        "an"
    } else {
        "a"
    }
}
