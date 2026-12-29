use crucible_codegen_common::permissions::{FILTERED_RESULTS, NO_PERMISSION};
use std::collections::BTreeMap;

use super::{
    Description, Service, Value, code, code_span, documentation, escaped, html_block, link, list,
    operation_path, string,
};

/// Markdown from the model (a permission's description) as one table
/// cell, its doc links resolved as the description's documentation is.
fn cell(service: &Service, markdown: &str) -> String {
    table_cell(&documentation::html_linked(service, markdown))
}

/// Documentation HTML as one table cell.
fn table_cell(html: &str) -> String {
    html.trim().replace('|', "&#124;").replace('\n', " ")
}

/// What the caller must hold (docs/permissions.md §6.3), or nothing for an
/// operation that declares nothing.
pub(super) fn authorization(op: &Value) -> String {
    let requirements = &op["requirements"];
    let Some(kind) = requirements["kind"].as_str() else {
        return String::new();
    };
    let mut out = "## Authorization\n\n".to_owned();
    // The `///` on `requires none` or `requires pending`: the reader-facing
    // reason, after the sentence, as model documentation.
    let reason = |out: &mut String| {
        if let Some(html) = requirements["renderedDocumentation"]["html"].as_str() {
            out.push_str(&html_block(html));
            out.push('\n');
        }
    };
    match kind {
        "none" => {
            out.push_str(&format!("{NO_PERMISSION}\n\n"));
            // Internal filters narrow the answer; which ones is not said.
            if requirements["filtered"].as_bool() == Some(true) {
                out.push_str(&format!("{FILTERED_RESULTS}\n\n"));
            }
            reason(&mut out);
        }
        // Only the server audience keeps a pending operation's reason.
        "pending" => {
            out.push_str(&format!(
                "Requirements not declared yet; the service checks them itself: {}\n\n",
                escaped(string(&requirements["reason"]))
            ));
            reason(&mut out);
        }
        "internal" => {
            for sentence in list(&op["requirementSentences"]) {
                out.push_str(string(sentence));
                out.push_str("\n\n");
            }
        }
        _ => {
            for sentence in list(&op["requirementDocumentation"]) {
                out.push_str(&html_block(string(&sentence["html"])));
                out.push('\n');
            }
            out.push_str(
                "| Mode | Permission | Resource type | Bindings | When | Notes |\n|---|---|---|---|---|---|\n",
            );
            for clause in list(&requirements["clauses"]) {
                let bindings: Vec<String> = list(&clause["bindings"])
                    .iter()
                    .map(|b| {
                        format!(
                            "{} = {}",
                            code(string(&b["identifier"])),
                            code(string(&b["value"]))
                        )
                    })
                    .collect();
                // `When` is the condition alone; a clause's own documentation
                // (what a handler checks, and when) is a note beside it.
                let when = clause["when"].as_str().map(code).unwrap_or_default();
                let notes = clause["renderedDocumentation"]["html"]
                    .as_str()
                    .map(table_cell)
                    .unwrap_or_default();
                out.push_str(&format!(
                    "| {} | {} | {} | {} | {} | {} |\n",
                    string(&clause["mode"]),
                    code(string(&clause["permission"])),
                    code(string(&clause["resourceType"])),
                    bindings.join(", "),
                    when,
                    notes
                ));
            }
            out.push('\n');
        }
    }
    out.push_str(&granted_by(op));
    out
}

/// Which roles grant what the operation requires (docs/roles.md §5), under
/// its requirements: the description's sentences, which name roles and
/// scopes even where every requirement is internal. Nothing for a service
/// without roles.
fn granted_by(op: &Value) -> String {
    let mut out = String::new();
    for sentence in list(&op["grantedByDocumentation"]) {
        out.push_str(&html_block(string(&sentence["html"])));
        out.push('\n');
    }
    out
}

/// One paragraph of documentation HTML without its `<p>`, to read inline
/// in a list item; anything longer stays as it is.
fn inline(html: &str) -> String {
    match html
        .strip_prefix("<p>")
        .and_then(|rest| rest.strip_suffix("</p>"))
    {
        Some(text) if !text.contains("<p>") => text.to_owned(),
        _ => html.to_owned(),
    }
}

/// What a scope is on, as prose: "one `note`", "every `note` under one
/// parent", "the whole service".
fn scope_on(d: &Description, scope: &Value) -> String {
    let resource = scope["resourceType"]
        .as_str()
        .or_else(|| {
            scope["resource"]
                .as_str()
                .and_then(|id| d.resources.get(id))
                .and_then(|r| r["name"].as_str())
        })
        .map(code)
        .unwrap_or_default();
    match string(&scope["kind"]) {
        "instance" => format!("one {resource}"),
        "every" => format!("every {resource} under one parent"),
        _ => "the whole service".to_owned(),
    }
}

/// `roles.md` (docs/roles.md §5): the scopes a binding is made at, then
/// each role in catalogue order with where it binds, who may hold and
/// assign it, and what it grants (public permissions only, outside the
/// server audience). Internal entries exist only in a server-audience
/// description.
pub(super) fn roles_page(service: &Service, d: &Description) -> Option<String> {
    let roles = list(&d.service["roles"]);
    if roles.is_empty() {
        return None;
    }
    let mut out = "# Roles\n\nWhat a role binding names: a role and an instance of one of its scopes. A binding covers the scope's resource and everything beneath it, including what is created later.\n\n".to_owned();
    if d.service["customRoles"] == true {
        out.push_str("Customers may also define roles of their own; a custom role may grant any grantable permission.\n\n");
    }
    out.push_str("## Scopes\n\n| Scope | On | Description |\n|---|---|---|\n");
    for scope in list(&d.service["scopes"]) {
        let mut description = cell(service, string(&scope["description"]));
        if scope["internal"] == true {
            description.push_str(" <strong>Internal</strong>");
        }
        if scope["deprecated"] == true {
            description.push_str(" <strong>Deprecated</strong>");
        }
        out.push_str(&format!(
            "| {} | {} | {} |\n",
            code(string(&scope["value"])),
            scope_on(d, scope),
            description.trim()
        ));
    }
    out.push_str("\n## Roles\n\n");
    let codes = |values: &Value| {
        list(values)
            .iter()
            .map(|v| code(string(v)))
            .collect::<Vec<_>>()
            .join(", ")
    };
    for role in roles {
        out.push_str(&format!("### {}\n\n", code_span(string(&role["value"]))));
        let mut flags = Vec::new();
        if role["internal"] == true {
            flags.push("<strong>Internal</strong>");
        }
        if role["deprecated"] == true {
            flags.push("<strong>Deprecated</strong>");
        }
        if !flags.is_empty() {
            out.push_str(&format!("{}\n\n", flags.join(" ")));
        }
        let description = string(&role["description"]);
        if !description.is_empty() {
            out.push_str(&html_block(&documentation::html_linked(
                service,
                description,
            )));
            out.push('\n');
        }
        out.push_str(&format!("- Scopes: {}.\n", codes(&role["scopes"])));
        out.push_str(&format!(
            "- Held by: {}.\n",
            if list(&role["holders"]).is_empty() {
                "any principal".to_owned()
            } else {
                codes(&role["holders"])
            }
        ));
        if !list(&role["assignedBy"]).is_empty() {
            out.push_str(&format!(
                "- Assigned by: holders of {} only.\n",
                codes(&role["assignedBy"])
            ));
        }
        let permissions: Vec<String> = list(&role["permissions"])
            .iter()
            .map(|p| code(string(&p["permission"])))
            .collect();
        if !permissions.is_empty() {
            out.push_str(&format!("- Grants: {}.\n", permissions.join(", ")));
        }
        for grant in list(&role["byService"]) {
            let mut line = format!(
                "- Grants {} as the service decides",
                code(string(&grant["permission"]))
            );
            if let Some(docs) = grant["documentation"].as_str() {
                line.push_str(&format!(": {}", inline(&cell(service, docs))));
            }
            out.push_str(&format!("{}\n", line.trim_end()));
        }
        out.push('\n');
        let mut grouped: BTreeMap<String, Vec<&Value>> = BTreeMap::new();
        for entry in list(&role["allowedOperations"]) {
            let resource = entry["resource"].as_str().unwrap_or_default();
            grouped.entry(resource.to_owned()).or_default().push(entry);
        }
        if !grouped.is_empty() {
            out.push_str("Allows (each entry describes one authorization clause; other clauses and assignment restrictions still apply):\n\n");
        }
        for (resource, entries) in grouped {
            let label = d
                .resources
                .get(&resource)
                .map(|r| string(&r["name"]))
                .unwrap_or("Service");
            out.push_str(&format!("#### {}\n\n", escaped(label)));
            for entry in entries {
                let Some(op) = d.operations.get(string(&entry["operation"])) else {
                    continue;
                };
                let mut qualifiers = Vec::new();
                if entry["mode"] == "filter" {
                    qualifiers.push("returns only what it covers".to_owned());
                }
                if entry["mode"] == "handler" {
                    qualifiers.push("checked by the service".to_owned());
                }
                if entry["conditional"] == true {
                    qualifiers.push("when a condition on the input holds".to_owned());
                }
                if entry["byService"] == true {
                    let mut text = "as the service decides".to_owned();
                    if let Some(docs) = entry["documentation"].as_str() {
                        let docs = docs.trim();
                        let docs = docs
                            .strip_suffix('.')
                            .filter(|s| !s.ends_with('.'))
                            .unwrap_or(docs);
                        text.push_str(&format!(": {}", inline(&cell(service, docs))));
                    }
                    qualifiers.push(text);
                }
                for assignment in list(&entry["assignments"]) {
                    qualifiers.push(format!(
                        "granting or revoking {} requires holders of {} at a scope covering the binding",
                        code(string(&assignment["role"])),
                        codes(&assignment["assignedBy"])
                    ));
                }
                let suffix = if qualifiers.is_empty() {
                    String::new()
                } else {
                    format!("; {}", qualifiers.join("; "))
                };
                out.push_str(&format!(
                    "- {} at {}{}.\n",
                    link(string(&op["name"]), &operation_path(op)),
                    codes(&entry["scopes"]),
                    suffix
                ));
            }
            out.push('\n');
        }
    }
    Some(out)
}

/// `permissions.md`: the registry by resource type, a table per tier
/// (docs/permissions.md §6.3). Internal entries exist only in a
/// server-audience description.
pub(super) fn permissions_page(service: &Service, d: &Description) -> Option<String> {
    let registry = list(&d.service["permissions"]);
    if registry.is_empty() {
        return None;
    }
    let mut out = "# Permissions\n\nWhat a grant names: a resource type and a permission value. Values are compared case-sensitively; a deprecated alias means the same as the value it names.\n\n".to_owned();
    for resource in registry {
        out.push_str(&format!(
            "## {}\n\nIdentifiers: {}.\n\n",
            code(string(&resource["resourceType"])),
            list(&resource["identifiers"])
                .iter()
                .map(|id| code(string(id)))
                .collect::<Vec<_>>()
                .join(", ")
        ));
        let permissions = list(&resource["permissions"]);
        for (tier, title, intro) in [
            ("public", "Permissions", ""),
            (
                "permissionOnly",
                "Permission-only",
                "Required by no operation: the service's policy checks them.\n\n",
            ),
            (
                "notGrantable",
                "Bundles",
                "Not grantable on their own: the service's policy confers them whole.\n\n",
            ),
            (
                "internal",
                "Internal",
                "The server's own vocabulary: never in a client, a public reference or a refusal.\n\n",
            ),
        ] {
            let rows: Vec<&Value> = permissions.iter().filter(|p| p["tier"] == tier).collect();
            if rows.is_empty() {
                continue;
            }
            out.push_str(&format!(
                "### {title}\n\n{intro}| Permission | Description |\n|---|---|\n"
            ));
            for p in rows {
                let mut description = cell(service, string(&p["description"]));
                if let Some(primary) = p["aliasOf"].as_str() {
                    description.push_str(&format!(
                        " <strong>Deprecated</strong> alias of {}.",
                        code(primary)
                    ));
                } else if p["deprecated"] == true {
                    description.push_str(" <strong>Deprecated</strong>");
                }
                out.push_str(&format!(
                    "| {} | {} |\n",
                    code(string(&p["value"])),
                    description.trim()
                ));
            }
            out.push('\n');
        }
    }
    Some(out)
}
