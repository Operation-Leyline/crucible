use crucible_codegen_common::documentation as docs;

use super::{
    DocNotes, Operation, Service, Shape, ShapeId, client_name, field, identifier, keyword, literal,
    method_name, models,
};

/// What a doc comment's `[Name]` links (decision 80) become: KDoc links,
/// `[label][fully.qualified.Name]`, so they resolve from any file, labelled
/// with the generated simple name.
pub(crate) struct Links<'a> {
    pub(crate) service: &'a Service,
    pub(crate) package: &'a str,
}

/// Separates the KDoc blocks of one rendered text, which is split again
/// after its doc links are restored: a noncharacter model text never keeps.
const BLOCK: char = '\u{fdd5}';

impl Links<'_> {
    /// The KDoc link to a doc link's target, or `None` for one Kotlin has no
    /// declaration for (a resource, a scalar).
    fn link(&self, target: crucible_ir::doc_links::DocTarget<'_>) -> Option<String> {
        use crucible_ir::doc_links::DocTarget;
        let package = self.package;
        let model = |id: &ShapeId, shape: &Shape| {
            (!matches!(shape, Shape::Simple(_) | Shape::Unit { .. }))
                .then(|| self.service.name_of(id).to_owned())
        };
        let client = client_name(self.service);
        let (label, reference) = match target {
            DocTarget::Service => (client.clone(), format!("{package}.{client}")),
            DocTarget::Operation(op) => {
                let name = method_name(op);
                (name.clone(), format!("{package}.{client}.{name}"))
            }
            DocTarget::Resource(_) => return None,
            DocTarget::Shape(id, shape) => {
                let name = model(id, shape)?;
                (name.clone(), format!("{package}.model.{name}"))
            }
            DocTarget::Member {
                shape,
                owner,
                member,
            } => {
                let owner_name = model(shape, owner)?;
                // A union's member is its variant class.
                let name = match owner {
                    Shape::Union(_) => models::variant(&member.name),
                    _ => field(&member.name),
                };
                (
                    format!("{owner_name}.{name}"),
                    format!("{package}.model.{owner_name}.{name}"),
                )
            }
            DocTarget::EnumValue {
                shape,
                owner,
                value,
            } => {
                let owner_name = model(shape, owner)?;
                let name = value.to_uppercase();
                (
                    format!("{owner_name}.{name}"),
                    format!("{package}.model.{owner_name}.{name}"),
                )
            }
        };
        // Only identifiers reach a link; anything else stays plain text. A
        // keyword is declared in backticks (`` `when` ``), and KDoc names it
        // the same way.
        let quoted = |text: &str| -> Option<String> {
            let parts: Option<Vec<String>> = text
                .split('.')
                .map(|part| {
                    identifier(part).then(|| {
                        if keyword(part) {
                            format!("`{part}`")
                        } else {
                            part.to_owned()
                        }
                    })
                })
                .collect();
            parts.map(|parts| parts.join("."))
        };
        Some(format!("[{}][{}]", quoted(&label)?, quoted(&reference)?))
    }

    /// Model Markdown as KDoc blocks, its doc links as KDoc links.
    fn blocks(&self, markdown: &str) -> Vec<String> {
        let markdown: String = markdown.chars().filter(|c| *c != BLOCK).collect();
        crucible_codegen_common::doc_links::render(
            self.service,
            &markdown,
            |text| docs::kdoc(text).join(&BLOCK.to_string()),
            |target| self.link(target),
        )
        .split(BLOCK)
        .filter(|block| !block.is_empty())
        .map(str::to_owned)
        .collect()
    }
}

/// One KDoc comment: the model's documentation, then Crucible's notes (already
/// Markdown), then block tags. Model prose is escaped by `docs`; notes and tags
/// interpolate model strings through [`code`], and a final guard keeps any of
/// them from closing the comment or opening a nested one.
pub(crate) fn kdoc(indent: &str, model: Option<&str>, notes: &[String], tags: &[String]) -> String {
    kdoc_with(None, indent, model, notes, tags, &DocNotes::default(), "")
}

/// [`kdoc_with`] for model documentation: its doc links become KDoc links.
pub(crate) fn kdoc_linked(
    links: &Links<'_>,
    indent: &str,
    model: Option<&str>,
    notes: &[String],
    tags: &[String],
    meta: &DocNotes,
    site: &str,
) -> String {
    kdoc_with(Some(links), indent, model, notes, tags, meta, site)
}

/// The same, plus the model's "Unstable."/"Since X." lines, a "Deprecated"
/// sentence (KDoc has no deprecation tag) and the `@Deprecated` annotation.
/// `site` is a use-site target such as `property:`, for a primary-constructor
/// parameter, which `@Deprecated` cannot annotate directly.
fn kdoc_with(
    links: Option<&Links<'_>>,
    indent: &str,
    model: Option<&str>,
    notes: &[String],
    tags: &[String],
    meta: &DocNotes,
    site: &str,
) -> String {
    let mut notes = notes.to_vec();
    // The model's own text (a `@since` version, a deprecation message) is
    // escaped, so a line of it that starts with `@` is not a block tag.
    let escape = crucible_codegen_common::docs::escape;
    notes.extend(meta.lines().iter().map(|line| escape(line)));
    if let Some(deprecated) = &meta.deprecated {
        notes.push(escape(&deprecated.sentence()));
    }
    let notes = &notes[..];
    let mut blocks = match (model, links) {
        (Some(model), Some(links)) => links.blocks(model),
        (model, _) => model.map(docs::kdoc).unwrap_or_default(),
    };
    blocks.extend(notes.iter().map(|note| docs::kdoc_guard(note)));
    // A comment that only tags a value still needs a summary line.
    if blocks.is_empty()
        && let Some(tag) = tags.first()
    {
        let (_, text) = tag.split_once(' ').unwrap_or_default();
        blocks.push(format!("Returns {text}."));
    }
    let mut out = format!("{indent}/**\n");
    for (index, block) in blocks.iter().enumerate() {
        if index > 0 {
            out.push_str(&format!("{indent} *\n"));
        }
        for line in docs::lines(block) {
            out.push_str(&format!("{indent} * {line}\n"));
        }
    }
    if !blocks.is_empty() && !tags.is_empty() {
        out.push_str(&format!("{indent} *\n"));
    }
    for line in tags.iter().flat_map(|tag| docs::lines(tag)) {
        out.push_str(&format!("{indent} * {}\n", docs::kdoc_guard(line)));
    }
    out.push_str(&format!("{indent} */\n"));
    if let Some(deprecated) = &meta.deprecated {
        out.push_str(&format!(
            "{indent}@{site}kotlin.Deprecated({})\n",
            literal(&deprecated.note())
        ));
    }
    out
}

/// Inline code for KDoc notes.
pub(crate) fn code(text: &str) -> String {
    docs::kdoc_code(text)
}

pub(crate) fn operation_kdoc(
    links: &Links<'_>,
    op: &Operation,
    variant: &str,
    params: &[(&str, &str)],
    returns: &str,
    throws: bool,
) -> String {
    let (service, package) = (links.service, links.package);
    // What the caller must hold, as the model states it (docs/permissions.md
    // §6.3): Markdown holding model text, rendered like model documentation.
    let mut notes: Vec<String> = crucible_codegen_common::docs::requirement_sentences(service, op)
        .iter()
        .flat_map(|sentence| docs::kdoc(sentence))
        .collect();
    if op.docs.is_none() {
        notes.push(format!("Calls the {} operation.", code(op.name())));
    }
    notes.push(variant.to_string());
    if let Some(token) = &op.idempotency_token {
        notes.push(format!(
            "The {} member is filled with a fresh idempotency token when omitted, so retries are safe.",
            code(token)
        ));
    } else if op.idempotent {
        notes.push("This operation is idempotent; the client may retry it.".into());
    } else if op.readonly {
        notes.push("This operation is read-only; the client may retry it.".into());
    }
    if let Some(page) = &op.paginated {
        notes.push(format!(
            "Paginated by {} and {}; the `Pages` variant walks every page.",
            code(&page.input_token),
            code(&page.output_token)
        ));
    }
    let mut tags: Vec<String> = params
        .iter()
        .map(|(n, d)| format!("@param {n} {d}"))
        .collect();
    tags.push(format!("@return {returns}"));
    if throws {
        for error in &op.errors {
            tags.push(format!(
                "@throws {package}.model.{} if the service returns {}",
                service.name_of(error),
                code(&error.to_string())
            ));
        }
        tags.push(format!(
            "@throws {package}.{} for any other error response",
            crucible_codegen_common::service_exception_name(service)
        ));
        tags.push(format!(
            "@throws {package}.NetworkError if the transport fails"
        ));
        if op.response_mode == crucible_ir::ir::ResponseMode::ServerStream {
            tags.push(format!(
                "@throws {package}.StreamProtocolError if the response does not use the Crucible stream profile"
            ));
        }
    }
    kdoc_linked(
        links,
        "    ",
        op.docs.as_deref(),
        &notes,
        &tags,
        &op.notes,
        "",
    )
}
