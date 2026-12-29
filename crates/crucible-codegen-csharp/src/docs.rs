use crucible_codegen_common::documentation as docs;

use super::{
    BTreeSet, DocNotes, Operation, Service, Shape, ShapeId, async_method_name, client_name,
    collection_cycle, field, literal, pascal, ty,
};

/// What a doc comment's `[Name]` links (decision 80) become: `<see
/// cref="..."/>` with a fully qualified reference, as `<exception cref>`
/// spells one, so it resolves from any file.
pub(crate) struct Links<'a> {
    pub(crate) service: &'a Service,
    pub(crate) ns: &'a str,
}

/// Separates the XML documentation blocks of one rendered text, which is
/// split again after its doc links are restored: a noncharacter model text
/// never keeps.
const BLOCK: char = '\u{fdd5}';

impl Links<'_> {
    /// The type a shape is generated as, if it is one of the service's.
    fn model(&self, id: &ShapeId, shape: &Shape) -> Option<String> {
        let generated = match shape {
            Shape::Structure(_) | Shape::Union(_) | Shape::Enum(_) | Shape::IntEnum(_) => true,
            Shape::List(_) | Shape::Map(_) => {
                collection_cycle(self.service, id, &mut BTreeSet::new())
            }
            Shape::Simple(_) | Shape::Unit { .. } => false,
        };
        generated.then(|| ty(self.service, id, self.ns))
    }

    /// The `<see>` to a doc link's target, or `None` for one C# has no
    /// declaration for (a resource, a scalar, a plain collection).
    fn link(&self, target: crucible_ir::doc_links::DocTarget<'_>) -> Option<String> {
        use crucible_ir::doc_links::DocTarget;
        let ns = self.ns;
        let client = format!("global::{ns}.{}", client_name(self.service));
        let cref = match target {
            DocTarget::Service => client,
            // The asynchronous form: every operation has exactly one.
            DocTarget::Operation(op) => format!("{client}.{}", async_method_name(op)),
            DocTarget::Resource(_) => return None,
            DocTarget::Shape(id, shape) => self.model(id, shape)?,
            DocTarget::Member {
                shape,
                owner,
                member,
            } => format!("{}.{}", self.model(shape, owner)?, field(&member.name)),
            DocTarget::EnumValue {
                shape,
                owner,
                value,
            } => format!("{}.{}", self.model(shape, owner)?, pascal(value)),
        };
        // Each name as C# writes it: `@` only before a keyword, which a
        // cref needs as source does (`Models.@event`).
        let cref = cref
            .split('.')
            .map(|part| crate::surface::identifier(part.trim_start_matches('@')))
            .collect::<Vec<_>>()
            .join(".");
        Some(format!("<see cref=\"{cref}\"/>"))
    }

    /// Model Markdown as XML documentation blocks, its doc links as `<see>`.
    fn blocks(&self, markdown: &str) -> Vec<String> {
        let markdown: String = markdown.chars().filter(|c| *c != BLOCK).collect();
        crucible_codegen_common::doc_links::render(
            self.service,
            &markdown,
            |text| docs::xmldoc(text).join(&BLOCK.to_string()),
            |target| self.link(target),
        )
        .split(BLOCK)
        .filter(|block| !block.is_empty())
        .map(str::to_owned)
        .collect()
    }
}

/// C# XML documentation. The first paragraph becomes `<summary>`, the rest
/// `<remarks>`; the model's own text is converted by `docs`, Crucible's notes
/// are escaped plain prose, and `tags` are complete elements.
pub(crate) fn xmldoc(
    indent: &str,
    model: Option<&str>,
    notes: &[String],
    tags: &[String],
) -> String {
    xmldoc_for(indent, model, notes, tags, &DocNotes::default())
}

/// The same, plus the model's "Unstable."/"Since X." lines, a "Deprecated"
/// paragraph and the `[Obsolete]` attribute. The generated files disable
/// CS0618, so only callers outside them are warned.
fn xmldoc_for(
    indent: &str,
    model: Option<&str>,
    notes: &[String],
    tags: &[String],
    meta: &DocNotes,
) -> String {
    xmldoc_with(None, indent, model, &[], notes, tags, meta)
}

/// [`xmldoc_for`] for model documentation, whose doc links become `<see>`.
pub(crate) fn xmldoc_linked(
    links: &Links<'_>,
    indent: &str,
    model: Option<&str>,
    notes: &[String],
    tags: &[String],
    meta: &DocNotes,
) -> String {
    xmldoc_with(Some(links), indent, model, &[], notes, tags, meta)
}

/// [`xmldoc_for`] with `rendered`: XML documentation blocks already rendered
/// from Markdown, after `notes` and before the model's own notes
/// ("Unstable.", "Deprecated.").
pub(super) fn xmldoc_with(
    links: Option<&Links<'_>>,
    indent: &str,
    model: Option<&str>,
    rendered: &[String],
    notes: &[String],
    tags: &[String],
    meta: &DocNotes,
) -> String {
    let mut meta_notes = meta.lines();
    if let Some(deprecated) = &meta.deprecated {
        meta_notes.push(deprecated.sentence());
    }
    let para = |note: &String| format!("<para>{}</para>", docs::xmldoc_text(note));
    let mut blocks = match (model, links) {
        (Some(model), Some(links)) => links.blocks(model),
        (model, _) => model.map(docs::xmldoc).unwrap_or_default(),
    };
    blocks.extend(notes.iter().map(para));
    blocks.extend(rendered.iter().cloned());
    blocks.extend(meta_notes.iter().map(para));
    if blocks.is_empty() {
        blocks.push("<para>Documented by its members.</para>".into());
    }
    let first = blocks.remove(0);
    let summary = first
        .strip_prefix("<para>")
        .and_then(|rest| rest.strip_suffix("</para>"))
        .map(str::to_string)
        .unwrap_or(first);
    let mut text = format!("<summary>\n{summary}\n</summary>");
    if !blocks.is_empty() {
        text.push_str(&format!("\n<remarks>\n{}\n</remarks>", blocks.join("\n")));
    }
    for tag in tags {
        text.push('\n');
        text.push_str(tag);
    }
    // C# ends a `///` comment at CR, NEL, LS and PS as well as LF.
    let mut out: String = docs::lines(&text)
        .into_iter()
        .map(|line| format!("{indent}/// {line}\n"))
        .collect();
    if let Some(deprecated) = &meta.deprecated {
        out.push_str(&format!(
            "{indent}[global::System.Obsolete({})]\n",
            literal(&deprecated.note())
        ));
    }
    out
}

pub(crate) fn param(name: &str, text: &str) -> String {
    format!("<param name=\"{name}\">{}</param>", docs::xmldoc_text(text))
}

pub(super) fn returns(text: &str) -> String {
    format!("<returns>{}</returns>", docs::xmldoc_text(text))
}

pub(crate) fn exception_tag(cref: &str, text: &str) -> String {
    format!(
        "<exception cref=\"{}\">{}</exception>",
        cref.replace('@', ""),
        docs::xmldoc_text(text)
    )
}

fn code(text: &str) -> String {
    text.to_string()
}

pub(crate) fn operation_xmldoc(
    links: &Links<'_>,
    op: &Operation,
    variant: &str,
    params: &[(&str, &str)],
    result: &str,
    throws: bool,
) -> String {
    let (service, ns) = (links.service, links.ns);
    let mut notes = vec![];
    // What the caller must hold, as the model states it (docs/permissions.md
    // §6.3): Markdown holding model text, rendered like model documentation.
    let requirements: Vec<String> =
        crucible_codegen_common::docs::requirement_sentences(service, op)
            .iter()
            .flat_map(|sentence| docs::xmldoc(sentence))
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
            "Paginated by {} and {}; the PagesAsync variant walks every page.",
            code(&page.input_token),
            code(&page.output_token)
        ));
    }
    let mut tags: Vec<String> = params.iter().map(|(n, d)| param(n, d)).collect();
    if !result.is_empty() {
        tags.push(returns(result));
    }
    if throws {
        for error in &op.errors {
            tags.push(exception_tag(
                &ty(service, error, ns),
                &format!("The service returned {error}."),
            ));
        }
        tags.push(exception_tag(
            &format!(
                "global::{ns}.{}",
                crucible_codegen_common::service_exception_name(service)
            ),
            "Any other error response.",
        ));
        tags.push(exception_tag(
            &format!("global::{ns}.NetworkError"),
            "The transport failed.",
        ));
        if op.response_mode == crucible_ir::ir::ResponseMode::ServerStream {
            tags.push(exception_tag(
                &format!("global::{ns}.StreamProtocolError"),
                "The response is not a valid Crucible stream: its profile, framing or a modeled value is malformed.",
            ));
        }
    }
    xmldoc_with(
        Some(links),
        "    ",
        op.docs.as_deref(),
        &requirements,
        &notes,
        &tags,
        &op.notes,
    )
}
