use super::{
    Description, File, Value, chained, code_span, current_reference, documented_sunset, list,
    literal, older_release, operation_path, release_path, scheme_header, shape_path, string,
    upgrade, version_header,
};

/// The first sentence of an item's documentation, as one line of plain
/// text: what an index line says about the page it links. The sentence is
/// the description's `summary`.
fn summary(item: &Value) -> String {
    plain(string(&item["summary"]))
}

/// Model text as inert Markdown text, for `llms.txt`, which an agent reads
/// as written: `<`, `>` and `&` as character references, which open no tag,
/// comment or entity, and every other ASCII punctuation character
/// backslash-escaped, so none opens a link, emphasis or code span.
pub(crate) fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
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

/// An index line's description: the page's own facts, then its summary
/// and badges.
fn described(facts: &str, item: &Value) -> String {
    let mut parts = vec![facts.to_owned()];
    let summary = summary(item);
    if !summary.is_empty() {
        parts.push(summary);
    }
    if item["internal"] == true {
        parts.push("Internal.".into());
    }
    if !item["notes"]["deprecated"].is_null() {
        parts.push("Deprecated.".into());
    }
    parts.join(" ")
}

/// `llms.txt` and `llms-full.txt` (llmstxt.org): an index of the pages for
/// an agent, which fetches Markdown rather than the single-page reference,
/// and every page in one file. Links are relative to the output's root,
/// where the pages sit under `src/` beside `index.html`.
pub(super) fn llms(d: &Description, pages: &[File]) -> [File; 2] {
    let title = string(&d.service["title"]);
    let mut about = summary(&d.service);
    if about.is_empty() {
        about = format!("The API reference of {}.", plain(title));
    }
    // The title is one heading's text: `plain` escapes what `heading`
    // does, and a URL's `:` too.
    let mut out = format!("# {}\n\n> {about}\n\n", plain(title));
    let mut facts = vec![format!(
        "Every page below is Markdown. Requests are {} over HTTP; each operation's page gives its method and URI, its headers, its request and response with an example, its errors and its pagination.",
        if d.service["protocol"] == "crucibleJson" {
            "JSON".to_owned()
        } else {
            format!("`{}`", string(&d.service["protocol"]))
        }
    )];
    let schemes: Vec<&str> = list(&d.service["auth"])
        .iter()
        .filter_map(|scheme| scheme_header(d, string(scheme)))
        .collect();
    if !schemes.is_empty() {
        facts.push(
            "Send `Authorization: Bearer <token>` unless an operation's page says it takes no credential."
                .into(),
        );
    }
    if let Some((documented, current)) = older_release(d) {
        let sunset = documented_sunset(d).map_or_else(String::new, |date| {
            format!(", which is supported until {}", code_span(date))
        });
        facts.push(format!(
            "This reference documents release {}{sunset}; the current release is {}, which has a reference of its own: [{}]({}llms.txt).",
            code_span(documented),
            code_span(current),
            plain(current),
            current_reference(current)
        ));
    }
    if let Some(header) = version_header(d) {
        // A third party's request names no release (decision 81).
        let signed = d.operations.values().any(|op| !op["sender"].is_null());
        facts.push(format!(
            "Send {} on every request you make{}.",
            code_span(&header),
            if signed {
                "; an operation a third party calls says what its sender sends instead"
            } else {
                ""
            }
        ));
    }
    facts.push("`describe.json` holds the whole reference as data (`crucible.describe/1`).".into());
    out.push_str(&facts.join(" "));
    out.push_str("\n\n## Overview\n\n");
    out.push_str("- [Service overview](src/index.md): protocol, authentication, service errors, and the operations of each resource\n");
    if pages.iter().any(|page| page.path == "src/permissions.md") {
        out.push_str("- [Permissions](src/permissions.md): every permission an operation can require, by resource type\n");
    }
    if pages.iter().any(|page| page.path == "src/roles.md") {
        out.push_str("- [Roles](src/roles.md): every role a binding names, the scopes it binds at, and what it grants\n");
    }
    out.push_str("\n## Operations\n\n");
    for op in d.operations.values() {
        let mut facts = format!(
            "{}.",
            code_span(&format!("{} {}", string(&op["method"]), string(&op["uri"])))
        );
        if let Some(sender) = op["sender"].as_object() {
            let name = plain(
                sender
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            );
            match sender.get("header").and_then(Value::as_str) {
                Some(header) => facts.push_str(&format!(
                    " Called by {name}, which signs it in the {} header.",
                    code_span(header)
                )),
                None => facts.push_str(&format!(" Called by {name}, which signs it.")),
            }
        }
        let mut line = described(&facts, op);
        // Which roles grant it (docs/roles.md §5): the sentence an agent
        // needs before it calls.
        for sentence in list(&op["grantedBySentences"]) {
            line.push(' ');
            line.push_str(string(sentence));
        }
        out.push_str(&format!(
            "- [{}](src/{}): {line}\n",
            string(&op["name"]),
            operation_path(op),
        ));
    }
    out.push_str("\n## Data types\n\n");
    for (id, shape) in &d.shapes {
        if crate::builtin(id) {
            continue;
        }
        let kind = if shape["error"].is_null() {
            string(&shape["kind"]).to_owned()
        } else {
            format!("error, HTTP {}", shape["error"]["status"])
        };
        out.push_str(&format!(
            "- [{}](src/{}): {}\n",
            string(&shape["name"]),
            shape_path(shape),
            described(&format!("{kind}."), shape)
        ));
    }
    if chained(d) {
        out.push_str("\n## Releases\n\n- [Releases](src/releases.md): every supported release, oldest first\n");
        for release in list(&d.versions["releases"]) {
            let name = string(&release["name"]);
            out.push_str(&format!(
                "- [{}](src/{}): what changed in {}{}\n",
                literal(name),
                release_path(name),
                literal(name),
                if release["current"] == true {
                    ", the current release"
                } else {
                    ""
                }
            ));
        }
        let releases = list(&d.versions["releases"]);
        for (from, to) in upgrade::pairs(d) {
            let (from, to) = (
                string(&releases[from]["name"]),
                string(&releases[to]["name"]),
            );
            out.push_str(&format!(
                "- [Upgrading from {} to {}]({}): every change a client of {} meets at {}, and what was added since{}\n",
                literal(from),
                literal(to),
                upgrade::href(d, from, to, ""),
                literal(from),
                literal(to),
                if upgrade::here(d) {
                    ""
                } else {
                    ", in the current release's reference"
                }
            ));
        }
    }
    out.push_str("\n## Optional\n\n");
    out.push_str("- [llms-full.txt](llms-full.txt): every page above in one file\n");
    out.push_str(
        "- [describe.json](describe.json): the whole reference as JSON (`crucible.describe/1`)\n",
    );
    out.push_str(
        "- [changes.json](changes.json): the release chain alone (`crucible.changes/1`)\n",
    );

    // The pages in the index's order, each under a comment naming its file,
    // so a reader can follow a page's relative links from it.
    let page = |path: &str| pages.iter().find(|page| page.path == path);
    let mut order: Vec<String> = vec![
        "src/index.md".into(),
        "src/permissions.md".into(),
        "src/roles.md".into(),
    ];
    order.extend(
        d.operations
            .values()
            .map(|op| format!("src/{}", operation_path(op))),
    );
    order.extend(
        d.shapes
            .iter()
            .filter(|(id, _)| !crate::builtin(id))
            .map(|(_, shape)| format!("src/{}", shape_path(shape))),
    );
    if chained(d) {
        order.push("src/releases.md".into());
        order.extend(
            list(&d.versions["releases"])
                .iter()
                .map(|release| format!("src/{}", release_path(string(&release["name"])))),
        );
        let releases = list(&d.versions["releases"]);
        let guides = if upgrade::here(d) {
            upgrade::pairs(d)
        } else {
            Vec::new()
        };
        order.extend(guides.into_iter().map(|(from, to)| {
            format!(
                "src/{}",
                upgrade::path(
                    string(&releases[from]["name"]),
                    string(&releases[to]["name"])
                )
            )
        }));
    }
    // Each page starts at a comment naming its file, its `=` runs longer
    // than any in the pages, so no page's text (a code block, an example)
    // can pose as a boundary. Its links are rebased onto the root, where
    // this file is.
    let pages: Vec<&File> = order.iter().filter_map(|path| page(path)).collect();
    let longest = pages
        .iter()
        .flat_map(|page| page.contents.split(|c| c != '=').map(str::len))
        .max()
        .unwrap_or(0);
    let rule = "=".repeat(longest.max(2) + 1);
    let full: Vec<String> = pages
        .iter()
        .map(|page| {
            let dir = page.path.rsplit_once('/').map_or("", |(dir, _)| dir);
            format!(
                "<!-- {rule} {} {rule} -->\n\n{}",
                page.path,
                rebase(page.contents.trim_end(), dir)
            )
        })
        .collect();
    [
        File {
            path: "llms.txt".into(),
            contents: out,
        },
        File {
            path: "llms-full.txt".into(),
            contents: full.join("\n\n"),
        },
    ]
}

/// A page's relative links (Markdown destinations and the `href`s of the
/// documentation's anchors) rewritten from its directory `dir` to the root.
/// An absolute URL, a fragment or a root path is left as it is.
fn rebase(contents: &str, dir: &str) -> String {
    use pulldown_cmark::{Event, Parser, Tag};
    let resolve = |destination: &str| -> Option<String> {
        if destination.is_empty()
            || destination.contains(':')
            || destination.starts_with(['#', '/'])
        {
            return None;
        }
        let mut parts: Vec<&str> = dir.split('/').filter(|p| !p.is_empty()).collect();
        for part in destination.split('/') {
            match part {
                "." => {}
                // Past the root, as a link to a reference beside this one
                // goes, the `..` stays.
                ".." if parts.last().is_none_or(|last| *last == "..") => parts.push(".."),
                ".." => {
                    parts.pop();
                }
                part => parts.push(part),
            }
        }
        Some(parts.join("/"))
    };
    let mut edits: Vec<(std::ops::Range<usize>, String)> = Vec::new();
    for (event, range) in Parser::new(contents).into_offset_iter() {
        match event {
            Event::Start(Tag::Link { dest_url, .. }) => {
                // The generator's links are inline: `[label](destination)`.
                let source = &contents[range.clone()];
                let written = format!("]({dest_url})");
                if let Some(at) = source.rfind(&written)
                    && let Some(rebased) = resolve(&dest_url)
                {
                    let start = range.start + at + 2;
                    edits.push((start..start + dest_url.len(), rebased));
                }
            }
            Event::Html(_) | Event::InlineHtml(_) => {
                let source = &contents[range.clone()];
                for (at, _) in source.match_indices("href=\"") {
                    let start = at + "href=\"".len();
                    let Some(length) = source[start..].find('"') else {
                        continue;
                    };
                    let destination = &source[start..start + length];
                    if let Some(rebased) = resolve(destination) {
                        let start = range.start + start;
                        edits.push((start..start + length, rebased));
                    }
                }
            }
            _ => {}
        }
    }
    edits.sort_by_key(|(range, _)| range.start);
    edits.dedup_by_key(|(range, _)| range.start);
    let mut out = String::with_capacity(contents.len());
    let mut at = 0;
    for (range, text) in edits {
        if range.start < at {
            continue;
        }
        out.push_str(&contents[at..range.start]);
        out.push_str(&text);
        at = range.end;
    }
    out.push_str(&contents[at..]);
    out
}
