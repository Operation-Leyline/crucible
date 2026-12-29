use super::{
    Description, GENERATED_NOTE, Value, authorization, badge, code, docs, documentation,
    external_link, fence, heading, history_cell, history_line, json, link, list, literal, notes,
    release_code, scheme_header, scheme_text, shape_path, string, type_of, version_header,
    version_note,
};

fn reason_item(reason: &Value, prefix: &str) -> String {
    let value = string(&reason["value"]);
    let label = if value.is_empty() { "\"\"" } else { value };
    let page = reason["docUrl"]
        .as_str()
        .map_or_else(|| code(label), |url| external_link(label, url));
    let description = cell_docs(reason, prefix);
    if description.trim().is_empty() {
        format!("- {page}\n")
    } else {
        format!("- {page}: {}\n", description.trim())
    }
}

pub(super) fn errors(d: &Description, ids: &Value, prefix: &str) -> String {
    if list(ids).is_empty() {
        return "No modeled errors.\n\n".into();
    }
    let mut out =
        "| Error | Code | HTTP status | Fault | Retryable | Description |\n|---|---|---|---|---|---|\n"
            .to_owned();
    let mut headers = std::collections::BTreeSet::new();
    // Errors whose body is a payload: their code is in the header alone.
    let mut payloads = Vec::new();
    for id in list(ids) {
        let shape = &d.shapes[string(id)];
        let e = &shape["error"];
        let retry = if e["retryable"].is_null() {
            "No"
        } else if e["retryable"]["throttling"] == true {
            "Yes (throttling)"
        } else {
            "Yes"
        };
        if let Some(header) = e["discriminatorHeader"].as_str() {
            headers.insert(header);
        }
        if e["bodyDiscriminator"].is_null() || !e["bindings"]["payload"].is_null() {
            payloads.push(code(string(&shape["name"])));
        }
        let wire = e["bodyDiscriminator"]
            .as_str()
            .unwrap_or(string(&e["wireCode"]));
        out.push_str(&format!(
            "| {}{} | {} | {} | {} | {retry} | {} |\n",
            link(
                string(&shape["name"]),
                &format!("{prefix}{}", shape_path(shape))
            ),
            badge(shape),
            e["docUrl"]
                .as_str()
                .map_or_else(|| code(wire), |url| external_link(wire, url)),
            e["status"],
            string(&e["fault"]),
            cell_docs(shape, prefix)
        ));
    }
    out.push('\n');
    for id in list(ids) {
        let shape = &d.shapes[string(id)];
        let error = &shape["error"];
        if let Some(member) = error["reasonMember"].as_str() {
            out.push_str(&format!(
                "{} reasons ({}):\n\n",
                code(string(&shape["name"])),
                code(member)
            ));
            for reason in list(&error["reasons"]) {
                out.push_str(&reason_item(reason, prefix));
            }
            out.push('\n');
        }
    }
    // How a reader tells the errors apart: the code travels in a header
    // beside the body.
    if let [header] = headers.into_iter().collect::<Vec<_>>()[..] {
        let body = if payloads.is_empty() {
            " and in its JSON body".to_owned()
        } else if payloads.len() < list(ids).len() {
            format!(
                ", and in its JSON body except for {}, whose body carries no code",
                payloads.join(", ")
            )
        } else {
            String::new()
        };
        out.push_str(&format!(
            "An error response names its code in the {} header{body}.\n\n",
            code(header)
        ));
    }
    out
}
/// An item's description cell, on a page at `prefix` from `src/`.
fn cell_docs(item: &Value, prefix: &str) -> String {
    let mut value = string(&item["documentation"]["html"])
        .replace('|', "&#124;")
        .replace('\n', " ");
    if item["internal"] == true {
        value.push_str(" <strong>Internal</strong>");
    }
    if !item["notes"]["deprecated"].is_null() {
        value.push_str(" <strong>Deprecated</strong>");
        let deprecated = &item["notes"]["deprecated"];
        if let Some(since) = deprecated["since"].as_str() {
            value.push_str(&format!(" since {}", code(since)));
        }
        if let Some(message) = deprecated["message"].as_str() {
            value.push_str(&documentation::html(message));
        }
    }
    if item["notes"]["unstable"] == true {
        value.push_str(" <strong>Unstable</strong>");
    }
    if let Some(since) = item["notes"]["since"].as_str()
        && item["history"]["added"].is_null()
    {
        value.push_str(&format!(" Since {}.", code(since)));
    }
    value.push_str(&history_cell(&item["history"], prefix));
    if let Some(links) = item["notes"]["externalDocs"].as_object() {
        for (name, url) in links {
            value.push_str(&documentation::html(&external_link(name, string(url))));
        }
    }
    value.replace('|', "&#124;").replace('\n', " ")
}
pub(super) fn target(d: &Description, m: &Value) -> String {
    if let Some(shape) = d.shapes.get(string(&m["target"]))
        && !crate::builtin(string(&m["target"]))
    {
        link(
            string(&m["targetName"]),
            &format!("../{}", shape_path(shape)),
        )
    } else {
        code(string(&m["targetType"]))
    }
}
fn constraint_text(value: &Value) -> String {
    let mut fields = Vec::new();
    for key in ["length", "range", "pattern"] {
        if !value[key].is_null() {
            fields.push(format!("{key}: {}", code(&value[key].to_string())));
        }
    }
    if value["uniqueItems"] == true {
        fields.push("Unique items".into());
    }
    if fields.is_empty() {
        "—".into()
    } else {
        fields.join("; ")
    }
}
pub(super) fn members(
    d: &Description,
    members: impl Iterator<Item = Value>,
    bindings: Option<&Value>,
) -> String {
    let mut out="| Member | Wire location | Type | Required | Default | Constraints | Description |\n|---|---|---|---|---|---|---|\n".to_owned();
    for m in members {
        let name = string(&m["name"]);
        let location =
            bindings.map_or_else(|| string(&m["wireName"]).to_owned(), |b| location(b, &m));
        let default = if m["default"].is_null() {
            "—".into()
        } else {
            // A string default is model text: inert in code.
            release_code(&m["default"].to_string())
        };
        let mut detail = cell_docs(&m, "../");
        if m["sensitive"] == true {
            detail.push_str(" <strong>Sensitive</strong>");
        }
        if m["clearable"] == true {
            detail.push_str(" <strong>Clearable:</strong> send <code>null</code> to clear; omit to leave unchanged.");
        }
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} |\n",
            code(name),
            code(&location),
            target(d, &m),
            if m["required"] == true { "Yes" } else { "No" },
            default,
            constraint_text(&m["constraints"]),
            detail
        ));
    }
    out.push('\n');
    out
}
fn location(b: &Value, m: &Value) -> String {
    let name = string(&m["name"]);
    if list(&b["labels"]).iter().any(|n| string(n) == name) {
        return format!("path: {name}");
    }
    for key in ["query", "headers"] {
        if let Some(binding) = list(&b[key]).iter().find(|v| string(&v["member"]) == name) {
            return format!("{key}: {}", string(&binding["name"]));
        }
    }
    if string(&b["payload"]["member"]) == name {
        return "payload".into();
    }
    format!("body: {}", string(&m["wireName"]))
}
fn message(d: &Description, op: &Value, request: bool) -> String {
    let (title, shape_key, bindings_key) = if request {
        ("Request", "input", "request")
    } else {
        ("Response", "output", "response")
    };
    let b = &op[bindings_key];
    let mut out = format!("## {title} syntax\n\n");
    let mut http = if request {
        format!("{} {} HTTP/1.1", string(&op["method"]), string(&op["uri"]))
    } else {
        format!("HTTP/1.1 {}", op["status"])
    };
    if request && !list(&b["query"]).is_empty() {
        let mut uri = string(&op["uri"]).to_owned();
        for query in list(&b["query"]) {
            let separator = if uri.contains('?') { '&' } else { '?' };
            uri.push_str(&format!(
                "{separator}{}={{{}}}",
                string(&query["name"]),
                string(&query["member"])
            ));
        }
        http = format!("{} {uri} HTTP/1.1", string(&op["method"]));
    }
    if let Some(headers) = op[if request {
        "protocolHeaders"
    } else {
        "responseProtocolHeaders"
    }]
    .as_object()
    {
        for (name, value) in headers {
            http.push_str(&format!("\n{name}: {}", string(value)));
        }
    }
    // What every request carries besides its modeled headers: the
    // credential and the release it is written for.
    if request {
        for scheme in list(&op["auth"]) {
            if let Some(header) = scheme_header(d, string(scheme)) {
                http.push_str(&format!("\n{header}"));
            }
        }
        // A third party's request names no release of this API.
        if let Some(header) = version_header(d).filter(|_| op["sender"].is_null()) {
            http.push_str(&format!("\n{header}"));
        }
    }
    for header in list(&b["headers"]) {
        http.push_str(&format!(
            "\n{}: {{{}}}",
            string(&header["name"]),
            string(&header["member"])
        ));
    }
    for header in list(&b["prefixHeaders"]) {
        http.push_str(&format!(
            "\n{}{{key}}: {{{}}}",
            string(&header["name"]),
            string(&header["member"])
        ));
    }
    if !b["payload"].is_null() {
        http.push_str(&format!("\n\n{{{}}}", string(&b["payload"]["member"])));
    }
    out.push_str(&fence("http", &http));
    if !request && op["responseMode"] == "server-stream" {
        let stream = &op["stream"];
        out.push_str(&format!(
            "Response cardinality is **stream**. Each {} event carries one {} value as JSON over \
             Server-Sent Events (SSE), profile {}.\n\n\
             A stream ends with exactly one {} event (`{{}}`) or {} event (`type`, `status`, `error`), \
             followed by EOF. EOF without a terminal event means the stream was interrupted.\n\n\
             The service request deadline continues after opening. Cancel the request or close \
             the SDK stream to stop reading. Cancellation at the client does not guarantee that \
             remote work has stopped. After opening, clients do not reconnect or replay the request.\n\n",
            code(string(&stream["itemEvent"])),
            type_of(d, &stream["item"]),
            code(string(&stream["profile"])),
            code(string(&stream["completeEvent"])),
            code(string(&stream["errorEvent"])),
        ));
        return out;
    }
    if request && version_header(d).is_some() && op["sender"].is_null() {
        out.push_str(&format!(
            "{} names the release this page describes. {}\n\n",
            code(string(&d.versions["carrier"]["name"])),
            version_note(d)
        ));
    }
    if let Some(shape) = d.shapes.get(string(&op[shape_key])) {
        let all = list(&shape["members"]);
        let parameters: Vec<_> = all
            .iter()
            .filter(|m| {
                !list(&b["body"])
                    .iter()
                    .any(|n| string(n) == string(&m["name"]))
                    && string(&b["payload"]["member"]) != string(&m["name"])
            })
            .cloned()
            .collect();
        if !parameters.is_empty() {
            out.push_str(&format!("### {title} parameters\n\n"));
            out.push_str(&members(d, parameters.into_iter(), Some(b)));
        }
        let body: Vec<_> = all
            .iter()
            .filter(|m| {
                list(&b["body"])
                    .iter()
                    .any(|n| string(n) == string(&m["name"]))
                    || string(&b["payload"]["member"]) == string(&m["name"])
            })
            .cloned()
            .collect();
        if !body.is_empty() {
            out.push_str(&format!("### {title} body\n\n"));
            let syntax: serde_json::Map<String, Value> = body
                .iter()
                .map(|m| {
                    (
                        string(&m["wireName"]).into(),
                        Value::String(format!("<{}>", string(&m["targetType"]))),
                    )
                })
                .collect();
            if b["payload"].is_null() {
                out.push_str(&fence("json", &json(&Value::Object(syntax))));
            }
            out.push_str(&members(d, body.into_iter(), Some(b)));
        }
        if all.is_empty() {
            out.push_str("No modeled members.\n\n");
        }
    } else {
        out.push_str("No modeled body.\n\n");
    }
    out
}

fn operation_example(op: &Value, key: &str, message: &Value, status: &Value) -> String {
    let mut wire = if key == "input" {
        format!(
            "{} {} HTTP/1.1",
            string(&message["method"]),
            string(&message["uri"])
        )
    } else {
        format!(
            "HTTP/1.1 {}",
            if message["responseCode"].is_null() {
                status
            } else {
                &message["responseCode"]
            }
        )
    };
    if let Some(headers) = message["headers"].as_object() {
        for (name, value) in headers {
            wire.push_str(&format!("\n{name}: {}", string(value)));
        }
    }
    if key == "output" && op["responseMode"] == "server-stream" {
        wire.push_str(&format!(
            "\n\nevent: {}\ndata: {}\n\nevent: {}\ndata: {{}}\n",
            string(&op["stream"]["itemEvent"]),
            string(&message["itemJson"]),
            string(&op["stream"]["completeEvent"]),
        ));
        return fence("http", &wire);
    }
    if !message["body"].is_null() {
        wire.push_str(&format!("\n\n{}", json(&message["body"])));
    }
    if !message["payload"].is_null() {
        let payload = &message["payload"];
        wire.push_str(&format!(
            "\n\n{}",
            if payload["encoding"] == "base64" {
                format!("<binary payload, base64: {}>", string(&payload["value"]))
            } else if payload["kind"] == "string" {
                string(&payload["value"]).to_owned()
            } else {
                json(&payload["value"])
            }
        ));
    }
    fence("http", &wire)
}

fn sample_warnings(sample: &Value, output_only: bool) -> String {
    let paths: Vec<_> = list(&sample["fallbacks"])
        .iter()
        .map(|fallback| string(&fallback["path"]))
        .filter(|path| !output_only || path.starts_with("output"))
        .map(code)
        .collect();
    if paths.is_empty() {
        String::new()
    } else {
        format!(
            "Placeholders that do not meet their constraints: {}.\n\n",
            paths.join(", ")
        )
    }
}

pub(super) fn operation(d: &Description, op: &Value) -> String {
    let mut out = format!(
        "# {}\n\n{}{}{}",
        string(&op["name"]),
        notes(op),
        docs(op),
        history_line(&op["history"], "../")
    );
    out.push_str(&format!(
        "Protocol: {}.\n\n## Authentication\n\n",
        code(string(&op["protocol"]))
    ));
    out.push_str(&authentication(d, op));
    out.push_str(&authorization(op));
    out.push_str(&message(d, op, true));
    out.push_str(&message(d, op, false));
    let streaming = op["responseMode"] == "server-stream";
    if streaming {
        out.push_str("## Opening errors\n\nBefore the stream opens, failures use the ordinary HTTP status, headers, and error body.\n\n");
    } else {
        out.push_str("## Errors\n\n");
    }
    out.push_str(&errors(d, &op["errors"], "../"));
    if streaming {
        out.push_str("## Late stream errors\n\nAfter opening, the HTTP status stays fixed. The `crucible.error` envelope gives the failure's `type` and `status`. Its `error` object carries all modeled fields as JSON, including members that an opening error binds to headers or a payload. An unmodeled failure can also end the stream.\n\n");
        let late_errors = list(&op["stream"]["lateErrors"]);
        if !late_errors.is_empty() {
            out.push_str("| Type | Status |\n|---|---|\n");
            for error in late_errors {
                out.push_str(&format!(
                    "| {} | {} |\n",
                    type_of(d, &error["shape"]),
                    error["status"]
                ));
            }
            out.push('\n');
        }
    }
    out.push_str("## Idempotency and retries\n\n");
    out.push_str(&format!(
        "Readonly: {}. Idempotent: {}.\n\n",
        op["readonly"], op["idempotent"]
    ));
    if let Some(token) = op["idempotencyToken"].as_str() {
        out.push_str(&format!(
            "Idempotency token: {}. {}\n\n",
            code(token),
            crucible_codegen_common::docs::IDEMPOTENCY_TOKEN_NOTE
        ));
    }
    if !op["pagination"].is_null() {
        out.push_str("## Pagination\n\n| Role | Member path |\n|---|---|\n");
        for key in ["inputToken", "outputToken", "items", "pageSize"] {
            if let Some(value) = op["pagination"][key].as_str() {
                out.push_str(&format!("| {key} | {} |\n", code(value)));
            }
        }
        out.push_str(
            "\nFollow the output token until absent or empty; reject repeated tokens.\n\n",
        );
    }
    let examples = list(&op["examples"]);
    if !examples.is_empty() {
        out.push_str("## Examples\n\n");
        for e in examples {
            out.push_str(&format!(
                "### {}\n\n{}",
                heading(string(&e["title"])),
                docs(e)
            ));
            if e["allowConstraintErrors"] == true {
                out.push_str("This example intentionally permits constraint violations.\n\n");
            }
            for (key, label) in [
                ("input", "Request"),
                (
                    "output",
                    if streaming {
                        "Response stream"
                    } else {
                        "Response"
                    },
                ),
                (
                    "error",
                    if streaming {
                        "Opening error response"
                    } else {
                        "Error response"
                    },
                ),
            ] {
                if !e[key].is_null() {
                    out.push_str(&format!("{label}:\n\n"));
                    let (message, status) = if key == "error" {
                        (&e[key]["message"], &e[key]["status"])
                    } else {
                        (&e[key], &op["status"])
                    };
                    out.push_str(&operation_example(op, key, message, status));
                }
            }
        }
        if streaming && examples.iter().all(|example| example["output"].is_null()) {
            out.push_str("### Generated response stream\n\nThe item comes from the model's types and constraints.\n\n");
            out.push_str(&sample_warnings(&op["sample"], true));
            out.push_str(&operation_example(
                op,
                "output",
                &op["sample"]["output"],
                &op["status"],
            ));
        }
    } else if !op["sample"].is_null() {
        // Without an example, the sample the model implies, marked as such.
        out.push_str(&format!("## Generated sample\n\n{GENERATED_NOTE}\n\n"));
        out.push_str(&sample_warnings(&op["sample"], false));
        for (key, label) in [
            ("input", "Request"),
            (
                "output",
                if streaming {
                    "Response stream"
                } else {
                    "Response"
                },
            ),
        ] {
            out.push_str(&format!("{label}:\n\n"));
            out.push_str(&operation_example(
                op,
                key,
                &op["sample"][key],
                &op["status"],
            ));
        }
    }
    out
}

/// Who calls a sender-signed operation (decision 81) and where its
/// signature travels, or nothing for an operation clients call.
fn sender(op: &Value) -> Option<String> {
    let sender = op["sender"].as_object()?;
    let name = literal(
        sender
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    );
    let header = sender
        .get("header")
        .and_then(Value::as_str)
        .unwrap_or_default();
    Some(format!(
        "Called by {name}, not by clients of this API. It takes no credential: {name} signs each request, and the service verifies the signature in the {} header.",
        code(header)
    ))
}

/// How the caller authenticates: each effective scheme as the header it
/// sends, or that the operation takes no credential.
fn authentication(d: &Description, op: &Value) -> String {
    if let Some(sender) = sender(op) {
        return format!("{sender}\n\n");
    }
    let schemes = list(&op["auth"]);
    if schemes.is_empty() {
        return "None: this operation takes no credential.\n\n".into();
    }
    let mut out = String::new();
    for scheme in schemes {
        out.push_str(&format!("- {}\n", scheme_text(d, string(scheme))));
    }
    out.push('\n');
    out
}

pub(super) fn shape_page(d: &Description, shape: &Value) -> String {
    let mut out = format!(
        "# {}\n\n{}{}{}Type: {}.\n\n",
        string(&shape["name"]),
        notes(shape),
        docs(shape),
        history_line(&shape["history"], "../"),
        code(string(&shape["kind"]))
    );
    if shape["sensitive"] == true {
        out.push_str("**Sensitive:** avoid logging this value.\n\n");
    }
    if let Some(url) = shape["error"]["docUrl"].as_str() {
        out.push_str(&format!(
            "Error documentation: {}.\n\n",
            external_link(string(&shape["error"]["wireCode"]), url)
        ));
    }
    if let Some(member) = shape["error"]["reasonMember"].as_str() {
        out.push_str(&format!(
            "## Reasons\n\nDesignated member: {}.\n\n",
            code(member)
        ));
        for reason in list(&shape["error"]["reasons"]) {
            out.push_str(&reason_item(reason, "../"));
        }
        out.push('\n');
    }
    if !list(&shape["members"]).is_empty() {
        out.push_str("## Members\n\n");
        out.push_str(&members(d, list(&shape["members"]).iter().cloned(), None));
        if shape["kind"] == "union" {
            out.push_str("A union carries exactly one member.\n\n");
        }
    }
    if !list(&shape["values"]).is_empty() {
        out.push_str("## Values\n\n| Name | Wire value | Description |\n|---|---|---|\n");
        for value in list(&shape["values"]) {
            out.push_str(&format!(
                "| {} | {} | {} |\n",
                code(string(&value["name"])),
                code(&value["value"].to_string()),
                cell_docs(value, "../")
            ));
        }
        out.push('\n');
    }
    if !shape["constraints"].is_null() {
        out.push_str(&format!(
            "Constraints: {}.\n\n",
            constraint_text(&shape["constraints"])
        ));
    }
    out
}
