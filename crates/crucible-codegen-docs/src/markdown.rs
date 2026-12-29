use crucible_codegen_common::describe::Description;
use crucible_codegen_common::documentation;
use crucible_ir::ir::Service;
use serde_json::Value;

use crate::File;

mod llms;
mod pages;
mod permissions;
mod releases;

use llms::llms;
pub(crate) use llms::plain;
use pages::{errors, members, operation, shape_page, target};
use permissions::{authorization, permissions_page, roles_page};
pub(crate) use releases::release_file;
use releases::{
    chained, change_section, element, history_cell, history_line, json_doc, label, release_page,
    release_path, releases_page, type_of,
};

pub(crate) mod upgrade;

/// What a generated sample is, as the static reference says it too.
const GENERATED_NOTE: &str = "Generated from the model's types and constraints, not written by the API's authors. Nothing beyond those constraints was checked, so the service may still refuse a value (a query its parser rejects, an id that does not exist).";

/// What a request without the release header gets (docs/api-versions.md).
const VERSION_NOTE: &str = "A request without it is served at the release the service chooses for unversioned requests, which may be an older one.";

/// The release this reference documents: the service's `version`, which a
/// reference of an older release (an SDK line, decision 79) names while
/// `versions.current` names the current one. `None` for a service without
/// an `api_version`.
fn documented(d: &Description) -> Option<&str> {
    d.versions["current"].as_str()?;
    d.service["version"].as_str()
}

/// The documented and current releases, when this reference documents an
/// older release than the current one.
fn older_release(d: &Description) -> Option<(&str, &str)> {
    let current = d.versions["current"].as_str()?;
    let documented = documented(d)?;
    (documented != current).then_some((documented, current))
}

/// The sunset date of the release this reference documents, if it has
/// one: the date its migration declares, after which it may be refused.
fn documented_sunset(d: &Description) -> Option<&str> {
    let documented = documented(d)?;
    list(&d.versions["releases"])
        .iter()
        .find(|release| release["name"].as_str() == Some(documented))?["sunset"]
        .as_str()
}

/// Where the current release's reference is, from the root of this one:
/// beside it, in the directory [`crate::release_directory`] names, as
/// [`crate::generate_releases`] lays every release out.
pub(crate) fn current_reference(current: &str) -> String {
    format!("../{}/", crate::release_directory(current))
}

/// The notice at the top of every page of an older release's reference
/// (decision 79): which release it documents, until when that release is
/// served, and a link to the current release's reference, from a page at
/// `depth` directories below `src/`. Nothing for the current release.
fn release_banner(d: &Description, depth: usize) -> Option<String> {
    let (documented, current) = older_release(d)?;
    let sunset = documented_sunset(d).map_or_else(String::new, |date| {
        format!(", which is supported until {}", release_code(date))
    });
    // `src/` and mdBook's `book/` sit at the same depth below the root, so
    // one relative link reaches the current reference from either.
    let root = "../".repeat(depth + 1);
    Some(format!(
        "> **An older release.** This reference documents release {}{sunset}. The current release is {}: see [its reference]({root}{}index.html).\n\n",
        release_code(documented),
        release_code(current),
        current_reference(current)
    ))
}

fn version_note(d: &Description) -> &'static str {
    if d.versions["unversioned"] == "required" {
        "A request without it is refused with HTTP 400, except for a sender-signed operation, which is served at the current release."
    } else {
        VERSION_NOTE
    }
}

/// The `Crucible-Version: <release>` line every request of a versioned
/// service sends at the release this reference documents, or nothing for a
/// service without an `api_version`.
fn version_header(d: &Description) -> Option<String> {
    let name = d.versions["carrier"]["name"].as_str()?;
    Some(format!("{name}: {}", documented(d)?))
}

/// The request header an authentication scheme puts on the wire, as the
/// request syntax shows it.
fn scheme_header(d: &Description, scheme: &str) -> Option<&'static str> {
    (d.service["authSchemes"][scheme]["kind"] == "bearer")
        .then_some("Authorization: Bearer {token}")
}

/// An authentication scheme, as a reader acts on it.
fn scheme_text(d: &Description, scheme: &str) -> String {
    match scheme_header(d, scheme) {
        Some(_) => format!(
            "Bearer token ({}): send {}.",
            code(scheme),
            code("Authorization: Bearer <token>")
        ),
        None => format!(
            "{}: {}",
            code(scheme),
            code(&d.service["authSchemes"][scheme].to_string())
        ),
    }
}

/// Text as a Markdown code span, whatever backticks it holds: a code span
/// reads nothing inside it as Markdown.
pub(crate) fn code_span(text: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let ticks = "`".repeat(longest + 1);
    let pad = if text.starts_with('`') || text.ends_with('`') {
        " "
    } else {
        ""
    };
    format!("{ticks}{pad}{text}{pad}{ticks}")
}

fn string(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
fn list(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}
fn escaped(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('|', "&#124;")
        .replace(['\n', '\r'], " ")
}
/// Model text as a heading's text: [`literal`], so every ASCII punctuation
/// character, `|`, `~`, `<` and `&` among them, reads back as written.
fn heading(text: &str) -> String {
    literal(text)
}
fn code(text: &str) -> String {
    format!("<code>{}</code>", escaped(text))
}
fn json(value: &Value) -> String {
    serde_json::to_string_pretty(value).expect("description JSON")
}
fn fence(language: &str, text: &str) -> String {
    // Modeled strings may themselves contain Markdown fences.
    let width = text
        .split(|c| c != '`')
        .map(str::len)
        .max()
        .unwrap_or(0)
        .max(2)
        + 1;
    let fence = "`".repeat(width);
    format!("{fence}{language}\n{text}\n{fence}\n\n")
}
fn docs(item: &Value) -> String {
    format!("{}\n", html_block(string(&item["documentation"]["html"])))
}
/// Documentation HTML as one CommonMark HTML block, which ends at the first
/// blank line: a code block's blank lines would end it inside `<pre>`, and
/// the rest would be read as Markdown, its links live. Inside `<pre>`, a
/// line break is `&#10;`, which the browser reads as one; elsewhere a blank
/// line separates nothing HTML needs.
fn html_block(html: &str) -> String {
    fn no_blank(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut lines = text.split('\n').peekable();
        let mut first = true;
        while let Some(line) = lines.next() {
            let last = lines.peek().is_none();
            if line.trim().is_empty() && !first && !last {
                continue;
            }
            if !first {
                out.push('\n');
            }
            out.push_str(line);
            first = false;
        }
        out
    }
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(start) = rest.find("<pre") {
        out.push_str(&no_blank(&rest[..start]));
        let end = rest[start..]
            .find("</pre>")
            .map_or(rest.len(), |end| start + end + "</pre>".len());
        out.push_str(&rest[start..end].replace('\n', "&#10;"));
        rest = &rest[end..];
    }
    out.push_str(&no_blank(rest));
    out
}
fn badge(item: &Value) -> &'static str {
    if item["internal"] == true {
        " **Internal**"
    } else {
        ""
    }
}
fn notes(item: &Value) -> String {
    let mut out = String::new();
    if item["internal"] == true {
        out.push_str("> **Internal API.**\n\n");
    }
    let n = &item["notes"];
    if !n["deprecated"].is_null() {
        let d = &n["deprecated"];
        let mut text = "Deprecated".to_owned();
        if let Some(since) = d["since"].as_str() {
            text.push_str(&format!(" since {since}"));
        }
        if let Some(message) = d["message"].as_str() {
            text.push_str(&format!(": {message}"));
        }
        out.push_str(&format!(
            "> **Deprecated.** {}\n\n",
            documentation::html(&text).trim().replace('\n', " ")
        ));
    }
    if n["unstable"] == true {
        out.push_str("> **Unstable API.** This API may change.\n\n");
    }
    // `@since` is the author's fallback for what is older than every
    // supported release (decision 77).
    if let Some(since) = n["since"].as_str()
        && item["history"]["added"].is_null()
    {
        out.push_str(&format!("Since {}.\n\n", code(since)));
    }
    if let Some(links) = n["externalDocs"].as_object() {
        for (name, url) in links {
            out.push_str(&documentation::html(&external_link(name, string(url))));
        }
        if !links.is_empty() {
            out.push('\n');
        }
    }
    out
}
/// An `@externalDocs` link as Markdown: its name is model text, escaped so
/// it opens no link, tag or heading of its own, and its URL a web or mail
/// address with what would end the link percent-encoded; a name alone
/// where the URL is neither.
fn external_link(name: &str, url: &str) -> String {
    use crucible_codegen_common::guide::{markdown_text, markdown_url};
    match markdown_url(url) {
        Some(url) => format!("[{}](<{url}>)", markdown_text(name)),
        None => markdown_text(name),
    }
}
fn operation_path(item: &Value) -> String {
    format!("operations/API_{}.md", string(&item["name"]))
}
fn shape_path(item: &Value) -> String {
    format!("shapes/{}.md", string(&item["name"]))
}
/// Model text (a release name is any visible ASCII) as Markdown text that
/// reads back exactly as written: every ASCII punctuation character
/// backslash-escaped, which CommonMark allows for any of them and renders
/// without the backslash, so none opens or closes a link, emphasis, a code
/// span, an entity or raw HTML. Line breaks become spaces.
fn literal(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\n' | '\r' => out.push(' '),
            c if c.is_ascii_punctuation() => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out
}
fn link(label: &str, path: &str) -> String {
    format!("[{}]({path})", literal(label))
}
/// A release name in `<code>`. Markdown still parses inline content between
/// raw HTML tags (a link or emphasis there is live) and shows a backslash
/// escape there as typed, so every ASCII punctuation character is a numeric
/// character reference instead, which both Markdown and HTML read as the
/// character itself.
fn release_code(name: &str) -> String {
    let mut out = String::from("<code>");
    for c in name.chars() {
        match c {
            '\n' | '\r' => out.push(' '),
            c if c.is_ascii_punctuation() => out.push_str(&format!("&#{};", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push_str("</code>");
    out
}
/// A link to a release's changelog from a page at `prefix` from `src/`:
/// every link to a release goes through here.
fn release_link(name: &str, prefix: &str) -> String {
    link(name, &format!("{prefix}{}", release_path(name)))
}

fn channel_message_link(d: &Description, id: &Value) -> String {
    let id = string(id);
    d.shapes.get(id).map_or_else(
        || code(&label(id)),
        |shape| link(string(&shape["name"]), &shape_path(shape)),
    )
}

pub(super) fn render(service: &Service, d: &Description) -> Vec<File> {
    let mut summary = "# Summary\n\n- [Service overview](index.md)\n".to_owned();
    let mut index = format!(
        "# {}\n\n{}{}Service version: {}.\n\n## Protocol\n\nWire protocol: {}.\n\n",
        heading(string(&d.service["title"])),
        notes(&d.service),
        docs(&d.service),
        release_code(string(&d.service["version"])),
        code(string(&d.service["protocol"]))
    );
    if let Some(header) = version_header(d) {
        let which = match older_release(d) {
            Some((documented, current)) => format!(
                ". This reference documents release {}; the current release is {}.",
                release_code(documented),
                release_code(current)
            ),
            None => ", the current release.".to_owned(),
        };
        index.push_str(&format!(
            "Every request names the release it is written for in a header: {}{which} {}\n\n",
            release_code(&header),
            version_note(d)
        ));
    }
    if chained(d) {
        index.push_str(&format!(
            "{} lists every supported release and what changed in each.\n\n",
            link("Releases", "releases.md")
        ));
    }
    index.push_str("## Authentication\n\n");
    if list(&d.service["auth"]).is_empty() {
        index.push_str("No default authentication schemes.\n\n");
    }
    for scheme in list(&d.service["auth"]) {
        index.push_str(&format!("- {}\n", scheme_text(d, string(scheme))));
    }
    if !list(&d.service["auth"]).is_empty() {
        index.push_str("\nAn operation that takes no credential says so on its page.\n");
    }
    if !list(&d.service["permissions"]).is_empty() {
        index.push_str(&format!(
            "\nOperations name what the caller must hold on which resource; {} lists every permission.\n",
            link("Permissions", "permissions.md")
        ));
    }
    if !list(&d.service["roles"]).is_empty() {
        index.push_str(&format!(
            "\nCallers hold roles, bound at scopes; {} lists every role, where it binds and what it grants, and each operation says which roles grant it.\n",
            link("Roles", "roles.md")
        ));
    }
    index.push_str("\n## Service errors\n\n");
    index.push_str(&errors(d, &d.service["errors"], ""));
    if !d.channels.is_empty() {
        index.push_str("## WebSocket channels\n\n");
        for channel in d.channels.values() {
            index.push_str(&format!(
                "### {}\n\n{}{}- Path `{}`\n- Client message {}\n- Server message {}\n\n",
                heading(string(&channel["name"])),
                notes(channel),
                docs(channel),
                string(&channel["path"]),
                channel_message_link(d, &channel["clientMessage"]),
                channel_message_link(d, &channel["serverMessage"]),
            ));
        }
    }
    index.push_str("## Operations\n\n");
    for group in groups(d) {
        let Some(resource) = group.resource else {
            summary.push_str("- Service operations\n");
            index.push_str("### Service operations\n\n");
            for op in &group.operations {
                let row = format!(
                    "{}{}",
                    link(string(&op["name"]), &operation_path(op)),
                    badge(op)
                );
                index.push_str(&format!("- {row}\n"));
                summary.push_str(&format!("  - {row}\n"));
            }
            index.push('\n');
            continue;
        };
        let name = string(&resource["name"]);
        index.push_str(&format!(
            "### {name}{}\n\n{}{}",
            badge(resource),
            notes(resource),
            docs(resource)
        ));
        let lifecycle: Vec<_> = ["create", "put", "read", "update", "delete", "list"]
            .into_iter()
            .filter_map(|slot| {
                let id = resource["lifecycle"][slot].as_str()?;
                Some((slot, d.operations.get(id)?))
            })
            .collect();
        // A resource with custom actions only has no lifecycle to tabulate.
        if !lifecycle.is_empty() {
            index.push_str("| Lifecycle | Operation |\n|---|---|\n");
            for (slot, op) in lifecycle {
                index.push_str(&format!(
                    "| {slot} | {}{} |\n",
                    link(string(&op["name"]), &operation_path(op)),
                    badge(op)
                ));
            }
            index.push('\n');
        }
        // The table of contents nests a resource under its parent, as the
        // model does.
        let indent = "  ".repeat(group.depth);
        summary.push_str(&format!("{indent}- {}\n", escaped(name)));
        for op in &group.operations {
            let row = format!(
                "{}{}",
                link(string(&op["name"]), &operation_path(op)),
                badge(op)
            );
            index.push_str(&format!("- {row}\n"));
            summary.push_str(&format!("{indent}  - {row}\n"));
        }
        index.push('\n');
    }
    let mut files = Vec::new();
    if let Some(page) = permissions_page(service, d) {
        summary.push_str("- [Permissions](permissions.md)\n");
        files.push(File {
            path: "src/permissions.md".into(),
            contents: page,
        });
    }
    if let Some(page) = roles_page(service, d) {
        summary.push_str("- [Roles](roles.md)\n");
        files.push(File {
            path: "src/roles.md".into(),
            contents: page,
        });
    }
    summary.push_str("- Data types\n");
    for op in d.operations.values() {
        files.push(File {
            path: format!("src/{}", operation_path(op)),
            contents: operation(d, op),
        });
    }
    for (id, shape) in &d.shapes {
        if crate::builtin(id) {
            continue;
        }
        summary.push_str(&format!(
            "  - {}{}\n",
            link(string(&shape["name"]), &shape_path(shape)),
            badge(shape)
        ));
        files.push(File {
            path: format!("src/{}", shape_path(shape)),
            contents: shape_page(d, shape),
        });
    }
    if chained(d) {
        summary.push_str("- [Releases](releases.md)\n");
        files.push(File {
            path: "src/releases.md".into(),
            contents: releases_page(d),
        });
        let releases = list(&d.versions["releases"]);
        // A release's own reference links the current reference's guides
        // instead of carrying its own (`upgrade::here`).
        let guides = if upgrade::here(d) {
            upgrade::pairs(d)
        } else {
            Vec::new()
        };
        for (index, release) in releases.iter().enumerate() {
            let name = string(&release["name"]);
            summary.push_str(&format!("  - {}\n", release_link(name, "")));
            files.push(File {
                path: format!("src/{}", release_path(name)),
                contents: release_page(d, release),
            });
            // Each upgrade guide under the release it starts from.
            for &(from, to) in guides.iter().filter(|(from, _)| *from == index) {
                let target = string(&releases[to]["name"]);
                let path = upgrade::path(name, target);
                summary.push_str(&format!(
                    "    - {}\n",
                    link(&format!("Upgrading to {target}"), &path)
                ));
                files.push(File {
                    path: format!("src/{path}"),
                    contents: upgrade::page(d, from, to),
                });
            }
        }
    }
    files.push(File {
        path: "src/SUMMARY.md".into(),
        contents: summary,
    });
    files.push(File {
        path: "src/index.md".into(),
        contents: index,
    });
    for file in &mut files {
        let depth = file.path.matches('/').count() - 1;
        file.contents = doc_links(d, &file.contents, &"../".repeat(depth));
        // Every page a reader can land on says which release it documents;
        // the table of contents is mdBook's navigation, not a page.
        if file.path != "src/SUMMARY.md"
            && let Some(banner) = release_banner(d, depth)
        {
            // Under the page's title, which every page starts with, and
            // one blank line before what followed it.
            let (title, rest) = file
                .contents
                .split_once('\n')
                .unwrap_or((&file.contents, ""));
            file.contents = format!("{title}\n\n{banner}{}", rest.trim_start_matches('\n'));
        }
    }
    let agents = llms(d, &files);
    files.extend(agents);
    files
}

/// One group of the reference's navigation: a resource and its operations,
/// or, without a resource, the operations bound to none.
struct Group<'a> {
    resource: Option<&'a Value>,
    depth: usize,
    operations: Vec<&'a Value>,
}

/// The description's `navigation`, resolved to its resources and
/// operations: the order every renderer lists the API in.
fn groups(d: &Description) -> Vec<Group<'_>> {
    list(&d.navigation)
        .iter()
        .filter_map(|group| {
            let resource = match group["resource"].as_str() {
                Some(id) => Some(d.resources.get(id)?),
                None => None,
            };
            Some(Group {
                resource,
                depth: group["level"].as_u64().unwrap_or_default() as usize,
                operations: list(&group["operations"])
                    .iter()
                    .filter_map(|id| d.operations.get(string(id)))
                    .collect(),
            })
        })
        .collect()
}

/// The pages' doc links (decision 80): each `<a data-crucible-ref="<id>">`
/// the description's documentation HTML carries becomes a link to the page
/// for the id, relative to the page at `prefix`, which mdBook rewrites to
/// its `.html` like any other: an operation's, a data type's, the overview
/// (for the service and a resource, which has a section there), and for a
/// member or enum value its type's page, or the operation's for a member of
/// its input or output. An id with no page loses the anchor, keeping its
/// text.
fn doc_links(d: &Description, contents: &str, prefix: &str) -> String {
    const OPEN: &str = "<a data-crucible-ref=\"";
    if !contents.contains(OPEN) {
        return contents.to_owned();
    }
    let mut out = String::with_capacity(contents.len());
    let mut rest = contents;
    while let Some(start) = rest.find(OPEN) {
        out.push_str(&rest[..start]);
        let after = &rest[start + OPEN.len()..];
        let Some(quote) = after.find("\">") else {
            out.push_str(&rest[start..]);
            return out;
        };
        let unescape = |text: &str| {
            text.replace("&quot;", "\"")
                .replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&amp;", "&")
        };
        // `<a data-crucible-ref="ID">`, or with ` data-crucible-operation="OP"`.
        let id = unescape(&after[..quote]);
        let marker = "\" data-crucible-operation=\"";
        let (operation, body) = match after[quote..].strip_prefix(marker) {
            Some(rest) => match rest.find("\">") {
                Some(end) => (Some(unescape(&rest[..end])), &rest[end + 2..]),
                None => (None, &after[quote + 2..]),
            },
            None => (None, &after[quote + 2..]),
        };
        // Links do not nest, so the next `</a>` closes this one.
        let end = body.find("</a>").unwrap_or(body.len());
        match page(d, &id, operation.as_deref()) {
            Some(page) => out.push_str(&format!(
                "<a href=\"{prefix}{}\">{}</a>",
                escaped(&page),
                &body[..end]
            )),
            None => out.push_str(&body[..end]),
        }
        rest = body.get(end + 4..).unwrap_or_default();
    }
    out.push_str(rest);
    out
}

/// The page, relative to `src/`, a doc link's id names.
/// `operation` is the operation an `[Operation.member]` link names.
fn page(d: &Description, id: &str, operation: Option<&str>) -> Option<String> {
    if Some(id) == d.service["id"].as_str() {
        return Some("index.md".into());
    }
    if let Some(op) = d.operations.get(id) {
        return Some(operation_path(op));
    }
    if d.resources.contains_key(id) {
        return Some("index.md".into());
    }
    let (shape, member) = match id.split_once('$') {
        Some((shape, _)) => (shape, true),
        None => (id, false),
    };
    if member {
        let carries = |op: &&Value| {
            op["input"].as_str() == Some(shape) || op["output"].as_str() == Some(shape)
        };
        let owner = operation
            .and_then(|id| d.operations.get(id))
            .filter(carries)
            .or_else(|| d.operations.values().find(carries));
        if let Some(op) = owner {
            return Some(operation_path(op));
        }
    }
    d.shapes
        .get(shape)
        .filter(|_| !crate::builtin(shape))
        .map(shape_path)
}
