use crucible_codegen_common::documentation as docs;

use super::{
    BTreeSet, DocNotes, Operation, Service, Shape, ShapeId, client_name, field, member_field,
    method, recursive_collection, ty,
};

/// What a doc comment's `[Name]` links (decision 80) become: Javadoc
/// `{@link}` tags with fully qualified references, so they resolve from any
/// file, and the generated simple name as their label.
pub(crate) struct Links<'a> {
    pub(crate) service: &'a Service,
    pub(crate) package: &'a str,
}

impl Links<'_> {
    /// The class a shape is generated as, if it is one: a structure,
    /// union, error, enum or recursive collection.
    fn class(&self, id: &ShapeId, shape: &Shape) -> Option<String> {
        let generated = match shape {
            Shape::Structure(_) | Shape::Union(_) | Shape::Enum(_) | Shape::IntEnum(_) => true,
            Shape::List(_) | Shape::Map(_) => {
                recursive_collection(self.service, id, id, &mut BTreeSet::new())
            }
            Shape::Simple(_) | Shape::Unit { .. } => false,
        };
        generated.then(|| ty(self.service, id, self.package))
    }

    /// The `{@link}` to a doc link's target, or `None` for one Java has no
    /// declaration for (a resource, a scalar, a plain collection).
    fn link(&self, target: crucible_ir::doc_links::DocTarget<'_>) -> Option<String> {
        use crucible_ir::doc_links::DocTarget;
        let client = client_name(self.service);
        let (reference, label) = match target {
            DocTarget::Service => (format!("{}.{client}", self.package), client),
            DocTarget::Operation(op) => {
                let name = method(op.name());
                (format!("{}.{client}#{name}", self.package), name)
            }
            DocTarget::Resource(_) => return None,
            DocTarget::Shape(id, shape) => {
                (self.class(id, shape)?, self.service.name_of(id).to_owned())
            }
            DocTarget::Member {
                shape,
                owner,
                member,
            } => {
                let field = member_field(&member.name, self.package);
                (
                    format!("{}#{field}", self.class(shape, owner)?),
                    format!("{}.{field}", self.service.name_of(shape)),
                )
            }
            DocTarget::EnumValue {
                shape,
                owner,
                value,
            } => {
                let constant = field(value).to_uppercase();
                (
                    format!("{}#{constant}", self.class(shape, owner)?),
                    format!("{}.{constant}", self.service.name_of(shape)),
                )
            }
        };
        Some(format!("{{@link {reference} {label}}}"))
    }

    /// Model Markdown as Javadoc blocks, its doc links as `{@link}` tags.
    fn blocks(&self, markdown: &str) -> Vec<String> {
        vec![crucible_codegen_common::doc_links::render(
            self.service,
            markdown,
            |text| docs::javadoc(text).join("\n"),
            |target| self.link(target),
        )]
        .into_iter()
        .filter(|block| !block.is_empty())
        .collect()
    }
}

// One Javadoc comment: the model's own documentation first, then Crucible's notes
// (already HTML), then block tags. Nothing here can emit a comment terminator,
// because every text source passes through `docs`.
pub(crate) fn javadoc(
    indent: &str,
    model: Option<&str>,
    notes: &[String],
    tags: &[String],
) -> String {
    javadoc_for(indent, model, notes, tags, &DocNotes::default())
}

// The same, plus the model's "Unstable."/"Since X." lines, the `@deprecated` tag
// and the annotation: javac's `-Xlint:dep-ann` wants the pair.
pub(crate) fn javadoc_for(
    indent: &str,
    model: Option<&str>,
    notes: &[String],
    tags: &[String],
    meta: &DocNotes,
) -> String {
    javadoc_with(None, indent, model, &[], notes, tags, meta)
}

/// [`javadoc_for`] for model documentation, whose doc links become
/// `{@link}` tags.
pub(crate) fn javadoc_linked(
    links: &Links<'_>,
    indent: &str,
    model: Option<&str>,
    notes: &[String],
    tags: &[String],
    meta: &DocNotes,
) -> String {
    javadoc_with(Some(links), indent, model, &[], notes, tags, meta)
}

/// [`javadoc_for`] with `rendered`: Javadoc blocks already rendered from
/// Markdown, after `notes` and before the model's own notes ("Unstable.").
fn javadoc_with(
    links: Option<&Links<'_>>,
    indent: &str,
    model: Option<&str>,
    rendered: &[String],
    notes: &[String],
    tags: &[String],
    meta: &DocNotes,
) -> String {
    let meta_notes: Vec<String> = meta
        .lines()
        .iter()
        .map(|line| docs::javadoc_text(line))
        .collect();
    let mut tags = tags.to_vec();
    if let Some(deprecated) = &meta.deprecated {
        tags.push(format!(
            "@deprecated {}",
            docs::javadoc_text(&deprecated.note())
        ));
    }
    let tags = &tags[..];
    let mut blocks = match (model, links) {
        (Some(model), Some(links)) => links.blocks(model),
        (model, _) => model.map(docs::javadoc).unwrap_or_default(),
    };
    blocks.extend(notes.iter().map(|note| format!("<p>{note}</p>")));
    blocks.extend(rendered.iter().cloned());
    blocks.extend(meta_notes.iter().map(|note| format!("<p>{note}</p>")));
    // A comment that only tags a value still needs a main description.
    if blocks.is_empty()
        && let Some(tag) = tags.first()
    {
        let (_, text) = tag.split_once(' ').unwrap_or_default();
        blocks.push(format!("<p>Returns {text}.</p>"));
    }
    let mut out = format!("{indent}/**\n");
    for line in blocks.iter().flat_map(|block| docs::lines(block)) {
        out.push_str(&format!("{indent} * {line}\n"));
    }
    if !blocks.is_empty() && !tags.is_empty() {
        out.push_str(&format!("{indent} *\n"));
    }
    for line in tags.iter().flat_map(|tag| docs::lines(tag)) {
        out.push_str(&format!("{indent} * {line}\n"));
    }
    out.push_str(&format!("{indent} */\n"));
    if meta.deprecated.is_some() {
        out.push_str(&format!("{indent}@Deprecated\n"));
    }
    out
}

pub(crate) fn code(text: &str) -> String {
    format!("<code>{}</code>", docs::javadoc_text(text))
}

/// Documents an operation method. `variant` says how this overload differs.
pub(crate) fn operation_javadoc(
    links: &Links<'_>,
    op: &Operation,
    variant: &str,
    params: &[(&str, &str)],
    returns: &str,
    throws: bool,
) -> String {
    let (service, package) = (links.service, links.package);
    let mut notes = vec![variant.to_string()];
    // What the caller must hold, as the model states it (docs/permissions.md
    // §6.3): Markdown holding model text, rendered like model documentation.
    let requirements: Vec<String> =
        crucible_codegen_common::docs::requirement_sentences(service, op)
            .iter()
            .flat_map(|sentence| docs::javadoc(sentence))
            .collect();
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
            "Paginated by {} / {}: see the {{@code Pages}} variants to walk every page.",
            code(&page.input_token),
            code(&page.output_token)
        ));
    }
    if op.response_mode == crucible_ir::ir::ResponseMode::ServerStream {
        notes.push(format!(
            "Iteration throws {{@link {package}.StreamProtocolError}} for malformed frames, invalid items or a missing terminal event."
        ));
    }
    let summary = op
        .docs
        .clone()
        .is_none()
        .then(|| format!("Calls the {} operation.", code(op.name())));
    notes.splice(0..0, summary);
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
    javadoc_with(
        Some(links),
        "    ",
        op.docs.as_deref(),
        &requirements,
        &notes,
        &tags,
        &op.notes,
    )
}
