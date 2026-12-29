//! Hover: what the word under the caret means. A keyword, built-in type or
//! built-in annotation explains itself from [`keywords::KEYWORDS`]; a declaration, or
//! a name that refers to one, shows its whole shape with its constraints; a
//! member shows its type, whether it is required, its default and every
//! constraint that applies to it. Code goes in fenced blocks tagged
//! [`FENCE`], so an editor highlights it as Crucible; prose stays outside.

use crucible_lang::ast::{
    Body, BodyKind, Constraint, ConstraintValue, Decl, ErrorEntry, Item, Member, MemberKind,
    NumLit, OpEntry, ResourceEntry, ResourceEntryKind, Value,
};
use crucible_lang::{Parsed, TokenKind};

use crate::analysis::{self, BUILTIN_TYPES, DEFAULT_LIBRARY, Index, Role};
use crate::insight;

mod keywords;
mod render;

#[cfg(test)]
use keywords::KEYWORDS;
use keywords::keyword;
#[cfg(test)]
use render::quote;
use render::{
    render_constraint, render_entry, render_item, render_member, render_type, render_value,
};

/// The language fenced code is tagged with. The IntelliJ plugin registers
/// its language with the id `Crucible` (`CrucibleLanguage`), and the
/// platform matches a fence's tag to a language id ignoring case, so its
/// own highlighter colors the block; `crucible` is also the `languageId`
/// clients open `.cru` documents with.
pub const FENCE: &str = "crucible";

/// The hover for the identifier at `offset` in `parsed`: its byte range and
/// Markdown. `package` is every file of the package, imports included; the
/// open document comes first, so its unsaved text wins.
pub fn hover(
    parsed: &Parsed,
    text: &str,
    index: &Index,
    package: &[Parsed],
    offset: usize,
) -> Option<(u32, u32, String)> {
    let model = Model {
        files: std::iter::once(parsed).chain(package).collect(),
    };
    if let Some((start, end)) = star_at(parsed, offset as u32) {
        return model
            .star(parsed, start)
            .map(|markdown| (start, end, markdown));
    }
    let (start, end, word) = analysis::ident_at(parsed, text, offset)?;
    let highlight = analysis::highlights(parsed, index)
        .into_iter()
        .find(|highlight| highlight.start == start)?;
    let markdown = match highlight.role {
        Role::Keyword => {
            let context = context(parsed, start)?;
            keyword(&word, context).map(|row| explain(row.0, row.2, row.3))
        }
        Role::Type if highlight.modifiers & DEFAULT_LIBRARY != 0 => {
            keyword(&word, "type").map(|row| explain(row.0, row.2, row.3))
        }
        Role::Decorator => match model.item(&word) {
            Some(item) if matches!(item.decl, Decl::Metadata(_)) => Some(model.declaration(item)),
            // `@name` is an annotation: one that is not built in explains
            // nothing, rather than what the bare word means elsewhere. A
            // bare decorator is a key a metadata declaration names.
            _ if annotated(parsed, start) => {
                keyword(&format!("@{word}"), "").map(|row| explain(row.0, row.2, row.3))
            }
            _ => keyword(&word, context(parsed, start)?).map(|row| explain(row.0, row.2, row.3)),
        },
        Role::Property => model.member(parsed, start),
        Role::Type | Role::Struct | Role::Enum | Role::Class | Role::Interface | Role::Function => {
            model.item(&word).map(|item| model.declaration(item))
        }
        _ => None,
    }?;
    Some((start, end, markdown))
}

/// The byte range of the `$*` whose `$` or `*` covers `offset`.
fn star_at(parsed: &Parsed, offset: u32) -> Option<(u32, u32)> {
    let significant: Vec<_> = parsed
        .tokens
        .iter()
        .filter(|token| !token.kind.is_trivia())
        .collect();
    significant.windows(2).find_map(|pair| {
        let (dollar, star) = (pair[0], pair[1]);
        (dollar.kind == TokenKind::Dollar
            && star.kind == TokenKind::Star
            && dollar.span.start <= offset
            && offset <= star.span.end)
            .then_some((dollar.span.start, star.span.end))
    })
}

/// Whether the identifier starting at `start` follows an `@`.
fn annotated(parsed: &Parsed, start: u32) -> bool {
    let at = parsed
        .tokens
        .partition_point(|token| token.span.start < start);
    at > 0 && parsed.tokens[at - 1].kind == TokenKind::At
}

/// A keyword's hover: the word, what it means, and an example.
fn explain(word: &str, about: &str, example: &str) -> String {
    format!("**{}**\n\n{about}\n\n{}", code(word), fence(example))
}

/// Where the keyword starting at `start` is: `declaration` for the word
/// that starts a declaration, `example` inside an operation's example, and
/// otherwise the kind of declaration around it.
fn context(parsed: &Parsed, start: u32) -> Option<&'static str> {
    let item = parsed
        .file
        .items
        .iter()
        .find(|item| item.span.start <= start && start < item.span.end)?;
    // Annotations, then modifiers, then the declaring word.
    let after = item
        .modifiers
        .last()
        .map(|modifier| modifier.span.end)
        .or_else(|| {
            item.annotations
                .last()
                .map(|annotation| annotation.span.end)
        })
        .unwrap_or(item.span.start);
    let first = parsed.tokens[parsed.tokens.partition_point(|t| t.span.start < after)..]
        .iter()
        .find(|token| token.kind == TokenKind::Ident);
    if first.is_some_and(|token| token.span.start == start) {
        return Some("declaration");
    }
    let in_example = |entries: &[OpEntry]| {
        entries.iter().any(|entry| {
            matches!(entry, OpEntry::Example(example)
                if example.span.start <= start && start < example.span.end)
        })
    };
    Some(match &item.decl {
        Decl::Service(_) => "service",
        Decl::Protocol(_) => "protocol",
        Decl::Resource(_) => "resource",
        Decl::Operation(operation) if in_example(&operation.entries) => "example",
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
    })
}

/// The files a hover can draw declarations from, the open one first.
struct Model<'a> {
    files: Vec<&'a Parsed>,
}

/// A member found by its name, with what holds it.
struct Found<'a> {
    member: &'a Member,
    /// `structure \`City\``, `the input of \`GetCity\``.
    container: String,
    /// The resource its `$members` draw from.
    resource: Option<&'a str>,
    union: bool,
    /// A `for` view's or an output's member: a representation of the
    /// resource, where a property's own `?` applies and an identifier takes
    /// its `as` spelling (decisions 34e, 34f).
    representation: bool,
    /// A member of a `structure .. for` view, the only place `$*` expands.
    view: bool,
}

impl<'a> Model<'a> {
    /// The declaration named `name`.
    fn item(&self, name: &str) -> Option<&'a Item> {
        self.files
            .iter()
            .flat_map(|parsed| &parsed.file.items)
            .find(|item| {
                analysis::describe(&item.decl).is_some_and(|(_, _, ident)| ident.name == name)
            })
    }

    /// A declaration's hover: its source form, what it is, its documentation
    /// and the types it is made of.
    fn declaration(&self, item: &Item) -> String {
        let mut out = vec![fence(&render_item(item))];
        out.extend(self.summary(item));
        if let Some(doc) = &item.doc {
            out.push(documentation(&doc.text));
        }
        match &item.decl {
            Decl::List(list) => out.extend(self.related("Items", &list.member.name)),
            Decl::Map(map) => {
                out.extend(self.related("Keys", &map.key.name));
                out.extend(self.related("Values", &map.value.name));
            }
            _ => {}
        }
        join(out)
    }

    /// Plain sentences about a declaration that its source form leaves to
    /// the reader: what its items are, what its constraints allow.
    fn summary(&self, item: &Item) -> Vec<String> {
        let mut out = Vec::new();
        match &item.decl {
            Decl::List(list) => {
                out.push(format!(
                    "A list of {} ({}).",
                    code(&list.member.name),
                    self.kind_of(&list.member.name)
                ));
                out.extend(constraint_sentence(
                    &[],
                    &list.constraints,
                    None,
                    Some(ITEMS),
                ));
            }
            Decl::Map(map) => {
                out.push(format!(
                    "A map from {} ({}) to {} ({}).",
                    code(&map.key.name),
                    self.kind_of(&map.key.name),
                    code(&map.value.name),
                    self.kind_of(&map.value.name)
                ));
                out.extend(constraint_sentence(
                    &[],
                    &map.constraints,
                    None,
                    Some(ENTRIES),
                ));
            }
            Decl::Scalar(scalar) => out.extend(constraint_sentence(
                &[],
                &scalar.constraints,
                None,
                unit_of_kind(&scalar.kind.name),
            )),
            Decl::Enum(enumeration) => {
                let base = enumeration
                    .base
                    .as_ref()
                    .map_or("string", |base| base.name.as_str());
                let count = enumeration.values.len();
                out.push(format!(
                    "A{} {base} enum with {count} value{}.",
                    if base == "integer" { "n" } else { "" },
                    if count == 1 { "" } else { "s" }
                ));
            }
            Decl::Structure(structure) => {
                if let Some(resource) = &structure.resource {
                    let names: Vec<String> = std::iter::once(resource)
                        .chain(&structure.also)
                        .map(|r| code(&r.name))
                        .collect();
                    out.push(if names.len() == 1 {
                        format!(
                            "A view of resource {}: its `$members` bind the resource's identifiers and properties.",
                            names[0]
                        )
                    } else {
                        format!(
                            "A view of resources {}: its `$members` bind their identifiers and properties, which each must declare identically.",
                            names.join(", ")
                        )
                    });
                }
            }
            Decl::Error(error) => {
                let mut facts = Vec::new();
                for entry in &error.entries {
                    match entry {
                        ErrorEntry::Status(status) => {
                            let fault = match status.text.chars().next() {
                                Some('4') => ", a client fault",
                                Some('5') => ", a server fault",
                                _ => "",
                            };
                            facts.push(format!("Sent with status {}{fault}.", status.text));
                        }
                        ErrorEntry::Retryable {
                            throttling,
                            reasons: Some(reasons),
                            ..
                        } => {
                            let names = reasons
                                .iter()
                                .map(|reason| reason.name.as_str())
                                .collect::<Vec<_>>()
                                .join(", ");
                            let classification = if *throttling { " as throttling" } else { "" };
                            facts.push(format!("Retryable{classification} for reasons [{names}]."));
                        }
                        ErrorEntry::Retryable { throttling, .. } => facts.push(
                            if *throttling {
                                "Retryable; it means throttling, so clients back off first."
                            } else {
                                "Retryable."
                            }
                            .to_owned(),
                        ),
                        ErrorEntry::Member(_) => {}
                    }
                }
                if !facts.is_empty() {
                    out.push(facts.join(" "));
                }
            }
            Decl::Operation(operation) => {
                if let Some(attachment) = &operation.attachment {
                    out.push(format!(
                        "Attached to resource {} with the {} role{}.",
                        code(&attachment.resource.name),
                        code(&attachment.role.name),
                        if attachment.collection {
                            ", on its collection"
                        } else {
                            ""
                        }
                    ));
                }
            }
            _ => {}
        }
        out
    }

    /// A type a declaration or member is made of, shown in full when the
    /// package declares it.
    fn related(&self, label: &str, name: &str) -> Vec<String> {
        let Some(item) = self.item(name) else {
            return Vec::new();
        };
        let mut out = vec![
            format!(
                "**{label}:** {}, {}",
                code(name),
                with_article(&self.kind_of(name))
            ),
            fence(&render_item(item)),
        ];
        out.extend(self.summary(item));
        out
    }

    /// What kind of type `name` is: `structure`, `string`, `built-in` ...
    fn kind_of(&self, name: &str) -> String {
        if BUILTIN_TYPES.contains(&name) {
            return "built-in".to_owned();
        }
        match self.item(name) {
            Some(item) => {
                analysis::describe(&item.decl).map_or_else(String::new, |(keyword, _, _)| keyword)
            }
            None => "not declared".to_owned(),
        }
    }

    /// The constraints declared on a type, if it is one that has any.
    fn constraints_of(&self, name: &str) -> &'a [Constraint] {
        match self.item(name).map(|item| &item.decl) {
            Some(Decl::Scalar(scalar)) => &scalar.constraints,
            Some(Decl::List(list)) => &list.constraints,
            Some(Decl::Map(map)) => &map.constraints,
            _ => &[],
        }
    }

    /// What a `length` on `name` counts.
    fn unit_of(&self, name: &str) -> Option<Unit> {
        if BUILTIN_TYPES.contains(&name) {
            return unit_of_kind(name);
        }
        match &self.item(name)?.decl {
            Decl::Scalar(scalar) => unit_of_kind(&scalar.kind.name),
            Decl::List(_) => Some(ITEMS),
            Decl::Map(_) => Some(ENTRIES),
            _ => None,
        }
    }

    /// The hover for the member or resource entry whose name starts at
    /// `start` in `parsed`.
    fn member(&self, parsed: &'a Parsed, start: u32) -> Option<String> {
        for item in &parsed.file.items {
            if let Decl::Resource(resource) = &item.decl
                && let Some(entry) = resource
                    .entries
                    .iter()
                    .find(|entry| entry.name.span.start == start)
            {
                return Some(self.resource_entry(&resource.name.name, entry));
            }
        }
        let found = find_member(parsed, start)?;
        let member = found.member;
        let mut out = vec![fence(&render_member(member))];
        match &member.kind {
            MemberKind::Field {
                optional,
                ty,
                default,
                ..
            } => {
                out.push(if found.union {
                    match ty {
                        Some(_) => format!("A member of {}.", found.container),
                        None => format!("A member of {}; it carries nothing.", found.container),
                    }
                } else if let Some(default) = default {
                    format!(
                        "A member of {}, defaulting to {} when omitted.",
                        found.container,
                        code(&render_value(default))
                    )
                } else if *optional {
                    format!("An optional member of {}.", found.container)
                } else {
                    format!("A required member of {}.", found.container)
                });
                if let Some(ty) = ty {
                    out.extend(self.constraints(&ty.constraints, &ty.name.name));
                }
                if let Some(doc) = &member.doc {
                    out.push(documentation(&doc.text));
                }
                if let Some(ty) = ty {
                    out.extend(self.type_sections(&ty.name.name));
                }
            }
            MemberKind::Elided {
                name,
                alias,
                optional,
            } => {
                let resources = insight::resources(&self.files);
                let entry = found
                    .resource
                    .and_then(|resource| insight::resource_entry(&resources, resource, &name.name));
                // In a representation a property's own `?` applies too.
                let loosened = found.representation
                    && entry.is_some_and(|(_, entry)| {
                        entry.kind == ResourceEntryKind::Property && entry.optional
                    });
                let presence = if *optional || loosened {
                    "An optional"
                } else {
                    "A required"
                };
                match entry {
                    Some((owner, entry)) => {
                        let keyword = match mutability(entry) {
                            "" => String::new(),
                            keyword => format!("{} ", code(keyword)),
                        };
                        out.push(format!(
                            "{presence} member of {}, bound to {keyword}{} {} of resource {}: {}.",
                            found.container,
                            entry_kind(entry),
                            code(&name.name),
                            code(&owner.name.name),
                            code(&render_type(&entry.ty))
                        ));
                        let own = found.resource == Some(owner.name.name.as_str());
                        if let Some(spelled) = entry.alias.as_ref().filter(|_| {
                            found.representation
                                && own
                                && alias.is_none()
                                && entry.kind == ResourceEntryKind::Id
                        }) {
                            out.push(format!(
                                "Named {} here: {}'s spelling of the identifier in its views and outputs.",
                                code(&spelled.name),
                                code(&owner.name.name)
                            ));
                        }
                        out.extend(self.constraints(&entry.ty.constraints, &entry.ty.name.name));
                        if let Some(doc) = member.doc.as_ref().or(entry.doc.as_ref()) {
                            out.push(documentation(&doc.text));
                        }
                        out.extend(self.type_sections(&entry.ty.name.name));
                    }
                    None => {
                        out.push(format!(
                            "{presence} member of {}, bound to {} of its resource.",
                            found.container,
                            code(&name.name)
                        ));
                        if let Some(doc) = &member.doc {
                            out.push(documentation(&doc.text));
                        }
                    }
                }
            }
            MemberKind::Include(_) | MemberKind::All(_) => return None,
        }
        Some(join(out))
    }

    /// `$*` at `start`: what it means, and what it includes here.
    fn star(&self, parsed: &'a Parsed, start: u32) -> Option<String> {
        let found = find_member(parsed, start)?;
        let row = keyword("$*", "structure")?;
        let mut out = vec![explain(row.0, row.2, row.3)];
        let resources = insight::resources(&self.files);
        match found
            .resource
            .filter(|_| found.view)
            .and_then(|name| resources.get(name))
        {
            Some(resource) => {
                let ids = resource
                    .entries
                    .iter()
                    .filter(|e| e.kind == ResourceEntryKind::Id);
                let properties = resource.entries.iter().filter(|e| {
                    e.kind == ResourceEntryKind::Property
                        && !e.modifiers.iter().any(|m| m.name == "writeonly")
                });
                let lines: Vec<String> = ids
                    .chain(properties)
                    .filter(|e| !e.name.is_missing())
                    .map(|e| {
                        let name = e.alias.as_ref().unwrap_or(&e.name);
                        let optional = if e.optional { "?" } else { "" };
                        format!("{}{optional}: {}", name.name, render_type(&e.ty))
                    })
                    .collect();
                if lines.is_empty() {
                    out.push(format!(
                        "Here it includes nothing: resource {} declares no identifier or readable property.",
                        code(&resource.name.name)
                    ));
                } else {
                    out.push(format!(
                        "Here it includes, from resource {}:",
                        code(&resource.name.name)
                    ));
                    out.push(fence(&lines.join("\n")));
                }
            }
            None => out.push(format!(
                "Here it is in {}, which is not a `for` view, so it includes nothing.",
                found.container
            )),
        }
        Some(join(out))
    }

    fn resource_entry(&self, resource: &str, entry: &ResourceEntry) -> String {
        let mut out = vec![fence(&render_entry(entry))];
        let what = match entry.kind {
            ResourceEntryKind::Id => format!("An identifier of resource {}.", code(resource)),
            ResourceEntryKind::Property => format!(
                "{} property of resource {}{}.",
                if entry.optional {
                    "An optional"
                } else {
                    "A required"
                },
                code(resource),
                match mutability(entry) {
                    "readonly" => ", assigned by the service",
                    "immutable" => ", set by `creates` or `puts` and fixed afterwards",
                    "writeonly" => ", written by inputs and never returned",
                    "immutable writeonly" => ", set once at creation and never returned",
                    _ => ", set at creation and changed by `updates`",
                }
            ),
        };
        out.push(what);
        if let Some(alias) = entry
            .alias
            .as_ref()
            .filter(|_| entry.kind == ResourceEntryKind::Id)
        {
            out.push(format!(
                "Shown as {} in {}'s own views and outputs; inputs bind it as {}.",
                code(&alias.name),
                code(resource),
                code(&entry.name.name)
            ));
        }
        out.extend(self.constraints(&entry.ty.constraints, &entry.ty.name.name));
        if let Some(doc) = &entry.doc {
            out.push(documentation(&doc.text));
        }
        out.extend(self.type_sections(&entry.ty.name.name));
        join(out)
    }

    /// The constraints that apply to a member of type `ty`: the member's
    /// own laid over its type's, each replacing the type's of its name.
    fn constraints(&self, own: &[Constraint], ty: &str) -> Option<String> {
        constraint_sentence(own, self.constraints_of(ty), Some(ty), self.unit_of(ty))
    }

    /// A member's type in full, and the item, key and value types of a
    /// list or map.
    fn type_sections(&self, name: &str) -> Vec<String> {
        let mut out = self.related("Type", name);
        match self.item(name).map(|item| &item.decl) {
            Some(Decl::List(list)) => out.extend(self.related("Items", &list.member.name)),
            Some(Decl::Map(map)) => {
                out.extend(self.related("Keys", &map.key.name));
                out.extend(self.related("Values", &map.value.name));
            }
            _ => {}
        }
        out
    }
}

/// A property's mutability keywords as written, or `` for read-write.
fn mutability(entry: &ResourceEntry) -> &'static str {
    let has = |word: &str| entry.modifiers.iter().any(|m| m.name == word);
    match (has("readonly"), has("immutable"), has("writeonly")) {
        (true, _, _) => "readonly",
        (false, true, true) => "immutable writeonly",
        (false, true, false) => "immutable",
        (false, false, true) => "writeonly",
        (false, false, false) => "",
    }
}

/// `identifier` or `property`.
fn entry_kind(entry: &ResourceEntry) -> &'static str {
    match entry.kind {
        ResourceEntryKind::Id => "identifier",
        ResourceEntryKind::Property => "property",
    }
}

/// `a structure`, `an enum`, `built-in`.
fn with_article(kind: &str) -> String {
    match kind {
        "built-in" | "not declared" => kind.to_owned(),
        // `a union`: only these vowels take `an` among the kinds.
        _ if kind.starts_with(['a', 'e', 'i', 'o']) => format!("an {kind}"),
        _ => format!("a {kind}"),
    }
}

/// The member whose name starts at `start`, in any member list of `parsed`.
fn find_member(parsed: &Parsed, start: u32) -> Option<Found<'_>> {
    let at = |member: &Member| match &member.kind {
        MemberKind::Field { name, .. } => name.span.start == start,
        MemberKind::Elided { name, alias, .. } => {
            name.span.start == start || alias.as_ref().is_some_and(|a| a.span.start == start)
        }
        MemberKind::All(span) => span.start == start,
        MemberKind::Include(_) => false,
    };
    fn bodies<'p>(
        entries: &'p [OpEntry],
        owner: String,
        at: &dyn Fn(&Member) -> bool,
    ) -> Option<(&'p Member, String, BodyKind)> {
        entries.iter().find_map(|entry| match entry {
            OpEntry::Body(Body { kind, members, .. }) => members.iter().find(|m| at(m)).map(|m| {
                let part = match kind {
                    BodyKind::Input => "input",
                    BodyKind::Output => "output",
                };
                (m, format!("the {part} of {owner}"), *kind)
            }),
            _ => None,
        })
    }
    for item in &parsed.file.items {
        let found = match &item.decl {
            Decl::Structure(structure) => structure.members.iter().find(|m| at(m)).map(|m| Found {
                member: m,
                container: format!("structure {}", code(&structure.name.name)),
                resource: structure.resource.as_ref().map(|r| r.name.as_str()),
                union: false,
                representation: structure.resource.is_some(),
                view: structure.resource.is_some(),
            }),
            Decl::Union(union) => union.members.iter().find(|m| at(m)).map(|m| Found {
                member: m,
                container: format!("union {}", code(&union.name.name)),
                resource: None,
                union: true,
                representation: false,
                view: false,
            }),
            Decl::Error(error) => error.entries.iter().find_map(|entry| match entry {
                ErrorEntry::Member(m) if at(m) => Some(Found {
                    member: m,
                    container: format!("error {}", code(&error.name.name)),
                    resource: None,
                    union: false,
                    representation: false,
                    view: false,
                }),
                _ => None,
            }),
            Decl::Operation(operation) => {
                bodies(&operation.entries, code(&operation.name.name), &at).map(
                    |(m, container, kind)| Found {
                        member: m,
                        container,
                        resource: operation
                            .attachment
                            .as_ref()
                            .map(|attachment| attachment.resource.name.as_str()),
                        union: false,
                        representation: kind == BodyKind::Output,
                        view: false,
                    },
                )
            }
            Decl::Template(template) => bodies(
                &template.entries,
                format!("template {}", code(&template.role.name)),
                &at,
            )
            .map(|(m, container, _)| Found {
                member: m,
                container,
                resource: None,
                union: false,
                representation: false,
                view: false,
            }),
            _ => None,
        };
        if found.is_some() {
            return found;
        }
    }
    None
}

/// What a `length` counts, singular and plural.
type Unit = (&'static str, &'static str);
const ITEMS: Unit = ("item", "items");
const ENTRIES: Unit = ("entry", "entries");

fn unit_of_kind(kind: &str) -> Option<Unit> {
    match kind {
        "string" => Some(("character", "characters")),
        "blob" => Some(("byte", "bytes")),
        _ => None,
    }
}

/// One sentence listing what constraints allow. `own` are a member's,
/// `inherited` its type's (`ty`); a member's constraint replaces its type's
/// of the same name, as the IR's effective constraints do.
fn constraint_sentence(
    own: &[Constraint],
    inherited: &[Constraint],
    ty: Option<&str>,
    unit: Option<Unit>,
) -> Option<String> {
    let both = !own.is_empty() && !inherited.is_empty();
    let from = |text: String| match ty {
        Some(ty) if both => format!("{text} (from {})", code(ty)),
        _ => text,
    };
    let mut parts = Vec::new();
    for constraint in inherited {
        match own.iter().find(|c| c.name.name == constraint.name.name) {
            Some(replacing) => parts.push(format!(
                "{} (the member's, replacing {}{})",
                describe(replacing, unit),
                code(&render_constraint(constraint)),
                ty.map(|ty| format!(" from {}", code(ty)))
                    .unwrap_or_default()
            )),
            None => parts.push(from(describe(constraint, unit))),
        }
    }
    for constraint in own {
        if !inherited
            .iter()
            .any(|c| c.name.name == constraint.name.name)
        {
            parts.push(if both {
                format!("{} (the member's)", describe(constraint, unit))
            } else {
                describe(constraint, unit)
            });
        }
    }
    if parts.is_empty() {
        return None;
    }
    let lead = match ty {
        Some(ty) if own.is_empty() => format!("Constraints from {}", code(ty)),
        _ => "Constraints".to_owned(),
    };
    Some(format!("{lead}: {}.", parts.join("; ")))
}

/// A constraint in words: `1 to 64 characters`, `matches ^[a-z]+$`.
fn describe(constraint: &Constraint, unit: Option<Unit>) -> String {
    let name = constraint.name.name.as_str();
    match (name, &constraint.value) {
        ("length", ConstraintValue::Range { min, max }) => match unit {
            Some(unit) => bounds(min.as_ref(), max.as_ref(), Some(unit)),
            None => format!("length {}", bounds(min.as_ref(), max.as_ref(), None)),
        },
        ("range", ConstraintValue::Range { min, max }) => {
            let text = bounds(min.as_ref(), max.as_ref(), None);
            if min.is_some() && max.is_some() && !text.starts_with("exactly") {
                format!("{text}, inclusive")
            } else {
                text
            }
        }
        ("pattern", ConstraintValue::Value(Value::Str(pattern))) => {
            format!("matches {}", code(&pattern.value))
        }
        ("unique", ConstraintValue::Flag) => "no duplicate items".to_owned(),
        ("format", ConstraintValue::Value(Value::Ident(format))) => {
            format!("written as {}", code(&format.name))
        }
        ("mediaType", ConstraintValue::Value(Value::Str(media))) => {
            format!("media type {}", code(&media.value))
        }
        _ => code(&render_constraint(constraint)),
    }
}

fn bounds(min: Option<&NumLit>, max: Option<&NumLit>, unit: Option<Unit>) -> String {
    // Singular only for one exact count: `at most 1 item`, `0 to 1 items`.
    let counted = |number: &str, single: bool| match unit {
        Some((one, _)) if single && number == "1" => format!("{number} {one}"),
        Some((_, many)) => format!("{number} {many}"),
        None => number.to_owned(),
    };
    match (min, max) {
        (Some(min), Some(max)) if min.text == max.text => {
            format!("exactly {}", counted(&min.text, true))
        }
        (Some(min), Some(max)) => format!("{} to {}", min.text, counted(&max.text, false)),
        (Some(min), None) => format!("at least {}", counted(&min.text, true)),
        (None, Some(max)) => format!("at most {}", counted(&max.text, true)),
        (None, None) => "any".to_owned(),
    }
}

// ---- Markdown --------------------------------------------------------------

/// Documentation as Markdown, with a code fence it leaves open closed, so
/// it cannot swallow what the hover shows after it.
fn documentation(text: &str) -> String {
    let mut out = text.trim().to_owned();
    let mut open: Option<(char, usize)> = None;
    for line in out.lines() {
        let line = line.trim_start();
        let Some(mark) = line.chars().next().filter(|c| *c == '`' || *c == '~') else {
            continue;
        };
        let run = line.chars().take_while(|c| *c == mark).count();
        if run < 3 {
            continue;
        }
        match open {
            None => open = Some((mark, run)),
            Some((open_mark, open_run))
                if mark == open_mark && run >= open_run && line[run..].trim().is_empty() =>
            {
                open = None;
            }
            Some(_) => {}
        }
    }
    if let Some((mark, run)) = open {
        out.push('\n');
        out.push_str(&mark.to_string().repeat(run));
    }
    out
}

/// The longest run of backticks in `text`.
fn backticks(text: &str) -> usize {
    text.split(|c| c != '`').map(str::len).max().unwrap_or(0)
}

/// Inline code that survives backticks in `text`.
fn code(text: &str) -> String {
    let longest = backticks(text);
    let ticks = "`".repeat(longest + 1);
    if longest == 0 {
        format!("{ticks}{text}{ticks}")
    } else {
        format!("{ticks} {text} {ticks}")
    }
}

/// A code block tagged [`FENCE`], fenced longer than any backtick run in it.
fn fence(body: &str) -> String {
    let ticks = "`".repeat(backticks(body).max(2) + 1);
    format!("{ticks}{FENCE}\n{body}\n{ticks}")
}

fn join(paragraphs: Vec<String>) -> String {
    paragraphs
        .into_iter()
        .filter(|paragraph| !paragraph.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The hover at the `nth` whole-word occurrence of `word` in `source`.
    fn hover_at(source: &str, word: &str, nth: usize) -> Option<String> {
        let parsed = crucible_lang::parse(source);
        let index = Index::new(std::slice::from_ref(&parsed));
        let offset = whole_words(source, word).nth(nth)?;
        hover(&parsed, source, &index, &[], offset).map(|(_, _, markdown)| markdown)
    }

    fn whole_words<'s>(source: &'s str, word: &'s str) -> impl Iterator<Item = usize> + 's {
        source
            .match_indices(word)
            .map(|(at, _)| at)
            .filter(move |at| {
                let before = source[..*at].chars().last();
                let after = source[at + word.len()..].chars().next();
                let part = |c: char| c.is_alphanumeric() || c == '_';
                !before.is_some_and(part) && !after.is_some_and(part)
            })
    }

    /// Every fence is tagged and closed, and no prose sentence is inside
    /// one: code blocks hold source, and everything else is outside them.
    fn assert_fenced(markdown: &str) {
        let mut open = false;
        for line in markdown.lines() {
            if line.starts_with("```") {
                if open {
                    assert_eq!(line, "```", "{markdown}");
                } else {
                    assert_eq!(line, format!("```{FENCE}"), "{markdown}");
                }
                open = !open;
            }
        }
        assert!(!open, "unclosed fence:\n{markdown}");
    }

    #[test]
    fn every_keyword_row_parses_and_is_what_its_word_hovers_to() {
        for (word, contexts, about, example) in KEYWORDS {
            let parsed = crucible_lang::parse(example);
            // The deprecated `public`'s own example is warned about.
            let problems: Vec<_> = parsed
                .diagnostics
                .iter()
                .filter(|d| !crate::actions::deprecated_public(&d.message))
                .collect();
            assert!(
                problems.is_empty(),
                "`{word}`'s example does not parse: {problems:?}\n{example}"
            );
            let bare = word.trim_start_matches('@');
            let index = Index::new(std::slice::from_ref(&parsed));
            let reached = whole_words(example, bare).any(|at| {
                hover(&parsed, example, &index, &[], at)
                    .is_some_and(|(_, _, markdown)| markdown.contains(about))
            });
            assert!(
                reached,
                "`{word}` ({contexts:?}) does not hover to its row in its own example:\n{example}"
            );
        }
    }

    #[test]
    fn only_rejected_declarations_hover_as_unsupported() {
        for (word, _, about, example) in KEYWORDS {
            let text = about.to_ascii_lowercase();
            if !["not supported", "not yet supported", "unsupported"]
                .iter()
                .any(|phrase| text.contains(phrase))
            {
                continue;
            }
            let package = crucible_lang::Package::new(
                "example.hover",
                vec![crucible_lang::SourceFile {
                    path: "example.cru".into(),
                    text: (*example).into(),
                }],
            );
            let rejection = format!("`{word}` declarations are not supported");
            assert!(
                crucible_lang::compile(&package, None)
                    .diagnostics
                    .iter()
                    .any(|item| item.diagnostic.message.starts_with(&rejection)),
                "stale hover for `{word}`: {about}"
            );
        }
    }

    #[test]
    fn a_word_means_one_thing_per_context() {
        for (index, (word, contexts, _, _)) in KEYWORDS.iter().enumerate() {
            for (other, other_contexts, _, _) in &KEYWORDS[index + 1..] {
                if word != other {
                    continue;
                }
                assert!(
                    !contexts.is_empty() && !other_contexts.is_empty(),
                    "`{word}` has a row for anywhere and another"
                );
                assert!(
                    !contexts.iter().any(|c| other_contexts.contains(c)),
                    "`{word}` has two rows for one context"
                );
            }
        }
    }

    #[test]
    fn release_header_hover_explains_the_default() {
        let text = hover_at(
            "service S { versionHeader \"Example-Version\" }",
            "versionHeader",
            0,
        )
        .unwrap();
        assert!(text.contains("Crucible-Version"));
        assert!(text.contains("64 bytes"));
    }
    #[test]
    fn unversioned_hover_explains_the_policy() {
        let text = hover_at("service S { unversioned required }", "unversioned", 0).unwrap();
        assert!(text.contains("HTTP 400"));
    }
    #[test]
    fn keywords_explain_themselves_with_a_fenced_example() {
        let source = r#"
@since("1")
readonly operation GetCity reads City {
    http GET "/cities/{cityId}"
    input {
        $cityId
        @query("v") verbose?: boolean
    }
}
metadata owner on operation: string
string Code { length 1..3 }
"#;
        let structure = hover_at(source, "operation", 0).unwrap();
        assert!(structure.starts_with("**`operation`**\n\nDeclares an operation"));
        assert!(structure.contains("```crucible\nreadonly operation GetCity reads City {"));
        assert_fenced(&structure);

        let reads = hover_at(source, "reads", 0).unwrap();
        assert!(reads.contains("implies `readonly`"), "{reads}");
        let query = hover_at(source, "query", 0).unwrap();
        assert!(query.starts_with("**`@query`**"), "{query}");
        assert!(query.contains("```crucible\noperation ListCities {"));
        assert!(
            hover_at(source, "since", 0)
                .unwrap()
                .contains("The version that added it.")
        );
        assert!(
            hover_at(source, "readonly", 0)
                .unwrap()
                .contains("only reads")
        );
        assert!(
            hover_at(source, "length", 0)
                .unwrap()
                .contains("inclusive at both ends")
        );
        assert!(
            hover_at(source, "string", 1)
                .unwrap()
                .contains("Unicode characters")
        );
        // `on` attaches an operation, but lists a metadata key's targets.
        let metadata = hover_at(source, "on", 0).unwrap();
        assert!(metadata.contains("What the key applies to"), "{metadata}");
        let attach = hover_at("operation Fix on City {}", "on", 0).unwrap();
        assert!(attach.contains("Attaches any other operation"), "{attach}");
        // The keyword starting a declaration, and the same word in an example.
        let examples = "operation A {\n    example \"x\" {\n        error NotFound {}\n    }\n}\nerror NotFound { status 404 }\n";
        assert!(
            hover_at(examples, "error", 0)
                .unwrap()
                .contains("The error the example's input produces")
        );
        assert!(
            hover_at(examples, "error", 1)
                .unwrap()
                .contains("Declares an error")
        );
        // A name that is only a word here explains nothing.
        assert_eq!(hover_at("operation A { http GET \"/\" }", "GET", 0), None);
    }

    const MODEL: &str = r#"
/// One audit event.
structure AuditEventData {
    id: AuditId
    at: timestamp
    note?: string { length ..200 }
}

/// Identifies an audit event.
string AuditId { length 1..64; pattern "^ae_[a-z0-9]+$" }

/// A page of events.
list AuditEventList: AuditEventData { length ..100 }

list Tags: Tag { length 1..10; unique }
string Tag { length 1..1 }

map Labels: LabelKey -> integer { length ..50 }
string LabelKey { pattern "^[a-z]+$" }

enum Size { SMALL = "small", LARGE }
enum Level: integer { LOW = 1 }

integer Count { range 0.. }
integer Percent { range 0..100 }

structure Page {
    /// The events on this page.
    events: AuditEventList
    tags?: Tags
    id: AuditId { length 1..32 }
    count: Count = 0
    size?: Size
    labels: Labels
}

union Shape { circle: string, empty }

error Throttled {
    status 429
    retryable throttling
    message: string
}

resource City {
    /// The city's code.
    id cityId: AuditId
    property name: string { length 1..40 }
}

structure CityData for City {
    $cityId as id
    $name?
}

readonly operation GetCity reads City {
    http GET "/cities/{cityId}"
    input { $cityId }
    output { city: CityData }
}
"#;

    #[test]
    fn a_list_shows_its_items_and_both_their_constraints() {
        // At the declaration and at a use, the same full shape.
        for nth in [0, 1] {
            let list = hover_at(MODEL, "AuditEventList", nth).unwrap();
            assert_fenced(&list);
            assert!(
                list.starts_with(
                    "```crucible\nlist AuditEventList: AuditEventData { length ..100 }\n```"
                ),
                "{list}"
            );
            assert!(
                list.contains("A list of `AuditEventData` (structure)."),
                "{list}"
            );
            assert!(list.contains("Constraints: at most 100 items."), "{list}");
            assert!(list.contains("A page of events."), "{list}");
            assert!(
                list.contains("**Items:** `AuditEventData`, a structure"),
                "{list}"
            );
            assert!(
                list.contains(
                    "```crucible\nstructure AuditEventData {\n    id: AuditId\n    at: timestamp\n    note?: string { length ..200 }\n}\n```"
                ),
                "{list}"
            );
        }
        let tags = hover_at(MODEL, "Tags", 0).unwrap();
        assert!(
            tags.contains("Constraints: 1 to 10 items; no duplicate items."),
            "{tags}"
        );
        // The item's own constraints, in words, under its declaration.
        assert!(
            tags.contains("```crucible\nstring Tag { length 1..1 }\n```"),
            "{tags}"
        );
        assert!(tags.contains("Constraints: exactly 1 character."), "{tags}");
    }

    #[test]
    fn a_map_shows_its_key_and_value() {
        let map = hover_at(MODEL, "Labels", 0).unwrap();
        assert_fenced(&map);
        assert!(map.contains("```crucible\nmap Labels: LabelKey -> integer { length ..50 }\n```"));
        assert!(
            map.contains("A map from `LabelKey` (string) to `integer` (built-in)."),
            "{map}"
        );
        assert!(map.contains("at most 50 entries"), "{map}");
        assert!(map.contains("**Keys:** `LabelKey`, a string"), "{map}");
        assert!(map.contains("matches `^[a-z]+$`"), "{map}");
    }

    #[test]
    fn simple_types_show_their_constraints_in_words() {
        let id = hover_at(MODEL, "AuditId", 1).unwrap();
        assert!(id.starts_with(
            "```crucible\nstring AuditId { length 1..64; pattern \"^ae_[a-z0-9]+$\" }\n```"
        ));
        assert!(
            id.contains("Constraints: 1 to 64 characters; matches `^ae_[a-z0-9]+$`."),
            "{id}"
        );
        assert!(id.contains("Identifies an audit event."));
        assert!(
            hover_at(MODEL, "Count", 0)
                .unwrap()
                .contains("Constraints: at least 0.")
        );
        assert!(
            hover_at(MODEL, "Percent", 0)
                .unwrap()
                .contains("Constraints: 0 to 100, inclusive.")
        );
        let size = hover_at(MODEL, "Size", 0).unwrap();
        assert!(
            size.contains("```crucible\nenum Size {\n    SMALL = \"small\"\n    LARGE\n}\n```")
        );
        assert!(size.contains("A string enum with 2 values."));
        assert!(
            hover_at(MODEL, "Level", 0)
                .unwrap()
                .contains("An integer enum with 1 value.")
        );
        let throttled = hover_at(MODEL, "Throttled", 0).unwrap();
        assert!(
            throttled.contains("Sent with status 429, a client fault."),
            "{throttled}"
        );
        assert!(throttled.contains("retryable throttling"));
    }

    #[test]
    fn a_structure_shows_every_member_with_its_constraints() {
        let page = hover_at(MODEL, "Page", 0).unwrap();
        assert_fenced(&page);
        assert!(page.contains(
            "structure Page {\n    events: AuditEventList\n    tags?: Tags\n    id: AuditId { length 1..32 }\n    count: Count = 0\n    size?: Size\n    labels: Labels\n}"
        ), "{page}");
        let view = hover_at(MODEL, "CityData", 0).unwrap();
        assert!(view.contains("structure CityData for City {\n    $cityId as id\n    $name?\n}"));
        assert!(view.contains("A view of resource `City`"));
    }

    #[test]
    fn a_view_of_several_resources_shows_them_all() {
        let source = "resource Job {\n    id jobId: string\n}\nresource Old {\n    id jobId: string\n}\nstructure Data for Job, Old {\n    $jobId\n}\n";
        let view = hover_at(source, "Data", 0).unwrap();
        assert!(view.contains("structure Data for Job, Old {"), "{view}");
        assert!(view.contains("A view of resources `Job`, `Old`"), "{view}");
    }

    #[test]
    fn a_member_shows_its_type_presence_and_constraints() {
        // A member constraint replaces its type's of the same name.
        let id = hover_at(MODEL, "id", 1).unwrap();
        assert_fenced(&id);
        assert!(
            id.starts_with("```crucible\nid: AuditId { length 1..32 }\n```"),
            "{id}"
        );
        assert!(
            id.contains("A required member of structure `Page`."),
            "{id}"
        );
        assert!(id.contains(
            "Constraints: 1 to 32 characters (the member's, replacing `length 1..64` from `AuditId`); matches `^ae_[a-z0-9]+$` (from `AuditId`)."
        ), "{id}");
        assert!(id.contains("**Type:** `AuditId`, a string"), "{id}");

        // The first two are in documentation.
        let events = hover_at(MODEL, "events", 2).unwrap();
        assert!(events.contains("The events on this page."));
        assert!(
            events.contains("Constraints from `AuditEventList`: at most 100 items."),
            "{events}"
        );
        // The list, then its items.
        assert!(
            events.contains("**Type:** `AuditEventList`, a list"),
            "{events}"
        );
        assert!(
            events.contains("**Items:** `AuditEventData`, a structure"),
            "{events}"
        );

        let count = hover_at(MODEL, "count", 0).unwrap();
        assert!(
            count.contains("A member of structure `Page`, defaulting to `0` when omitted."),
            "{count}"
        );
        let size = hover_at(MODEL, "size", 0).unwrap();
        assert!(
            size.contains("An optional member of structure `Page`."),
            "{size}"
        );
        assert!(size.contains("enum Size {"), "{size}");
        let note = hover_at(MODEL, "note", 0).unwrap();
        assert!(
            note.contains("Constraints: at most 200 characters."),
            "{note}"
        );
        let empty = hover_at(MODEL, "empty", 0).unwrap();
        assert!(
            empty.contains("A member of union `Shape`; it carries nothing."),
            "{empty}"
        );
    }

    #[test]
    fn resource_bindings_show_the_entry_they_bind() {
        let entry = hover_at(MODEL, "cityId", 0).unwrap();
        assert!(
            entry.starts_with("```crucible\nid cityId: AuditId\n```"),
            "{entry}"
        );
        assert!(
            entry.contains("An identifier of resource `City`."),
            "{entry}"
        );
        assert!(entry.contains("The city's code."));
        assert!(entry.contains("Constraints from `AuditId`"), "{entry}");

        let view = hover_at(MODEL, "cityId", 1).unwrap();
        assert!(
            view.starts_with("```crucible\n$cityId as id\n```"),
            "{view}"
        );
        assert!(view.contains(
            "A required member of structure `CityData`, bound to identifier `cityId` of resource `City`: `AuditId`."
        ), "{view}");
        assert!(view.contains("The city's code."));

        let name = hover_at(MODEL, "name", 1).unwrap();
        assert!(
            name.contains("An optional member of structure `CityData`, bound to property `name`"),
            "{name}"
        );
        assert!(name.contains("Constraints: 1 to 40 characters."), "{name}");

        let input = hover_at(MODEL, "cityId", 3).unwrap();
        assert!(
            input.contains("A required member of the input of `GetCity`"),
            "{input}"
        );
    }

    #[test]
    fn entries_show_their_keywords_presence_and_spelling() {
        let source = "resource Inbox {
    id inboxId: InboxId as id
    immutable property address: Address
    property note?: Note
    writeonly property secret: Secret
}
structure InboxData for Inbox {
    $*
}
structure Loose {
    $*
}
";
        let id = hover_at(source, "inboxId", 0).unwrap();
        assert!(
            id.starts_with(
                "```crucible
id inboxId: InboxId as id
```"
            ),
            "{id}"
        );
        assert!(
            id.contains(
                "Shown as `id` in `Inbox`'s own views and outputs; inputs bind it as `inboxId`."
            ),
            "{id}"
        );
        let address = hover_at(source, "address", 0).unwrap();
        assert!(
            address.starts_with(
                "```crucible
immutable property address: Address
```"
            ),
            "{address}"
        );
        assert!(
            address.contains("A required property of resource `Inbox`, set by `creates` or `puts` and fixed afterwards."),
            "{address}"
        );
        let note = hover_at(source, "note", 0).unwrap();
        assert!(
            note.starts_with(
                "```crucible
property note?: Note
```"
            ),
            "{note}"
        );
        assert!(note.contains("An optional property"), "{note}");

        // `$*` explains itself and lists what it includes here: the
        // identifier under its spelling, then the readable properties.
        let parsed = crucible_lang::parse(source);
        let index = Index::new(std::slice::from_ref(&parsed));
        let at = source.find("$*").unwrap();
        for offset in [at, at + 1, at + 2] {
            let (start, end, star) = hover(&parsed, source, &index, &[], offset).unwrap();
            assert_eq!((start as usize, end as usize), (at, at + 2));
            assert!(
                star.contains("Here it includes, from resource `Inbox`:"),
                "{star}"
            );
            assert!(
                star.contains(
                    "```crucible
id: InboxId
address: Address
note?: Note
```"
                ),
                "{star}"
            );
            assert_fenced(&star);
        }
        let loose = source.rfind("$*").unwrap();
        let (_, _, star) = hover(&parsed, source, &index, &[], loose).unwrap();
        assert!(star.contains("not a `for` view"), "{star}");
    }

    #[test]
    fn bindings_show_presence_and_spelling_where_they_apply() {
        let source = "resource Inbox {
    id inboxId: InboxId as id
    property note?: Note
}
structure InboxView for Inbox {
    $inboxId
    $note
}
operation EditInbox updates Inbox {
    input {
        $inboxId
        $note
        $*
    }
}
";
        // A view: the property's `?` applies, and the identifier its spelling.
        let view_note = hover_at(source, "note", 1).unwrap();
        assert!(
            view_note.contains("An optional member of structure `InboxView`"),
            "{view_note}"
        );
        let view_id = hover_at(source, "inboxId", 1).unwrap();
        assert!(view_id.contains("Named `id` here"), "{view_id}");
        // An input asks for what it needs, by identifier name.
        let input_note = hover_at(source, "note", 2).unwrap();
        assert!(
            input_note.contains("A required member of the input of `EditInbox`"),
            "{input_note}"
        );
        let input_id = hover_at(source, "inboxId", 2).unwrap();
        assert!(!input_id.contains("Named `id`"), "{input_id}");
        // `$*` in an input expands to nothing: lowering refuses it there.
        let parsed = crucible_lang::parse(source);
        let index = Index::new(std::slice::from_ref(&parsed));
        let at = source.find("$*").unwrap();
        let (_, _, star) = hover(&parsed, source, &index, &[], at).unwrap();
        assert!(star.contains("not a `for` view"), "{star}");
        assert!(!star.contains("Here it includes,"), "{star}");
    }

    #[test]
    fn code_spans_and_fences_survive_backticks() {
        assert_eq!(code("a`b"), "`` a`b ``");
        assert_eq!(fence("x"), "```crucible\nx\n```");
        assert_eq!(fence("```"), "````crucible\n```\n````");
        assert_eq!(quote("a\"b\\c"), "\"a\\\"b\\\\c\"");
    }

    #[test]
    fn an_unclosed_fence_in_documentation_is_closed() {
        let source = "/// Like this:\n/// ```crucible\n/// list A: B\nlist Items: Item { length ..5 }\nstring Item { length 1..3 }\n";
        let items = hover_at(source, "Items", 0).unwrap();
        assert_fenced(&items);
        // What follows the documentation is still outside any fence.
        assert!(
            items.ends_with(
                "```crucible\nstring Item { length 1..3 }\n```\n\nConstraints: 1 to 3 characters."
            ),
            "{items}"
        );
        assert_eq!(documentation("a\n~~~\nb\n~~~"), "a\n~~~\nb\n~~~");
        assert_eq!(documentation("a\n````\nb"), "a\n````\nb\n````");
    }

    #[test]
    fn only_built_in_annotations_explain_themselves() {
        let source = "structure A {\n    @length(1) @internal @sensitive a: string\n}\nmetadata k on member conflicts sensitive\n";
        assert_eq!(hover_at(source, "length", 0), None);
        assert_eq!(hover_at(source, "internal", 0), None);
        assert_eq!(hover_at(source, "sensitive", 0), None);
        // A key a metadata declaration names is the modifier it means.
        let conflict = hover_at(source, "sensitive", 1).unwrap();
        assert!(conflict.contains("redacted from logs"), "{conflict}");
    }

    #[test]
    fn counts_are_singular_only_when_exact() {
        let source =
            "string A { length 0..1 }\nstring B { length ..1 }\nlist C: A { length 1..1 }\n";
        assert!(
            hover_at(source, "A", 0)
                .unwrap()
                .contains("0 to 1 characters.")
        );
        assert!(
            hover_at(source, "B", 0)
                .unwrap()
                .contains("at most 1 character.")
        );
        assert!(
            hover_at(source, "C", 0)
                .unwrap()
                .contains("exactly 1 item.")
        );
    }

    #[test]
    fn template_hover_explains_what_operations_inherit() {
        let source = "template lists {\n    paginated(items: items)\n}\n";
        assert_eq!(hover_at(source, "lists", 0), None);
        assert_eq!(hover_at(source, "paginated", 0), None);
        assert!(
            hover_at(source, "template", 0)
                .unwrap()
                .contains("every operation of the role")
        );
    }
}
