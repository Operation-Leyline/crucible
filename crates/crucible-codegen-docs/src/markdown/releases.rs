use super::{
    Description, Value, code, docs, escaped, heading, link, list, members, older_release, page,
    release_code, release_link, string, target, upgrade,
};

/// A release's changelog page, relative to `src/`: `releases/<file>.md`,
/// with [`release_file`] naming the file.
pub(super) fn release_path(name: &str) -> String {
    format!("releases/{}.md", release_file(name))
}

/// A release's name as one file name every platform accepts, and a link
/// carries unchanged: letters, digits, `.`, `-` and `+` are kept, and any
/// other byte is `_` and its two hex digits, `_` itself included, so two
/// names never share a file. A leading or trailing `.`, and a name Windows
/// reserves for a device (`con`, `nul`, `com1`...), have their first
/// character escaped too. A release name is any visible ASCII.
pub(crate) fn release_file(name: &str) -> String {
    const DEVICES: &[&str] = &[
        "con", "prn", "aux", "nul", "com0", "com1", "com2", "com3", "com4", "com5", "com6", "com7",
        "com8", "com9", "lpt0", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8",
        "lpt9",
    ];
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let escape_first = DEVICES.contains(&stem.as_str()) || name.starts_with('.');
    let last = name.len().saturating_sub(1);
    let mut out = String::with_capacity(name.len());
    for (index, byte) in name.bytes().enumerate() {
        let kept = byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'+');
        let escaped = !kept || (index == 0 && escape_first) || (index == last && byte == b'.');
        if escaped {
            out.push_str(&format!("_{byte:02X}"));
        } else {
            out.push(char::from(byte));
        }
    }
    // Every file system takes a name of 255 bytes; an upgrade guide's file
    // holds two of these. A longer one keeps its start, then `~`, which the
    // escaping never writes, and a hash of the whole name.
    if out.len() > RELEASE_FILE_MAX {
        let keep = RELEASE_FILE_MAX - 17;
        out = format!("{}~{:016x}", &out[..keep], fnv1a(name.as_bytes()));
    }
    out
}

/// The longest [`release_file`] name, in bytes: two, `_to_` and `.md` stay
/// under 255.
const RELEASE_FILE_MAX: usize = 120;

/// The 64-bit FNV-1a hash: a fixed function, so a file name is the same on
/// every build.
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// Whether the chain has more than the current release: only then does the
/// reference have release pages to link (the JSON's `versions` is there
/// either way).
pub(super) fn chained(d: &Description) -> bool {
    list(&d.versions["releases"]).len() > 1
}

/// An element's dates (decision 77), each release linked to its changelog
/// from a page at `prefix`: "Added in v2.", "Changed in v3.", and the
/// releases that cannot see it. Empty for an element older than every
/// supported release that no migration changed.
fn dates(history: &Value, prefix: &str) -> Vec<String> {
    let releases = |key: &str| {
        list(&history[key])
            .iter()
            .map(|name| release_link(string(name), prefix))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut parts = Vec::new();
    if let Some(added) = history["added"].as_str() {
        parts.push(format!("Added in {}.", release_link(added, prefix)));
    }
    if !list(&history["changed"]).is_empty() {
        parts.push(format!("Changed in {}.", releases("changed")));
    }
    if !list(&history["missing"]).is_empty() {
        parts.push(format!("Clients of {} do not see it.", releases("missing")));
    }
    parts
}

/// The dates under a page's title.
pub(super) fn history_line(history: &Value, prefix: &str) -> String {
    let parts = dates(history, prefix);
    if parts.is_empty() {
        String::new()
    } else {
        format!("{}\n\n", parts.join(" "))
    }
}

/// The same dates inside a table cell.
pub(super) fn history_cell(history: &Value, prefix: &str) -> String {
    dates(history, prefix)
        .iter()
        .map(|part| format!(" {part}"))
        .collect()
}

/// An id as the model names it: `Shape`, `Shape.member`, `Operation`.
pub(super) fn label(id: &str) -> String {
    id.split_once('#')
        .map_or(id, |(_, name)| name)
        .replace('$', ".")
}

/// The element `id` in code, linked to its page from a release page when
/// the description has one.
pub(super) fn element(d: &Description, id: &Value) -> String {
    let id = string(id);
    match page(d, id, None) {
        Some(page) => format!("<a href=\"../{}\">{}</a>", escaped(&page), code(&label(id))),
        None => code(&label(id)),
    }
}

/// A type by id, as a member table shows it: linked to its page, or the
/// kind of a prelude type.
pub(super) fn type_of(d: &Description, id: &Value) -> String {
    let kind = d
        .shapes
        .get(string(id))
        .map_or(Value::Null, |s| s["kind"].clone());
    target(
        d,
        &serde_json::json!({"target": id, "targetName": label(string(id)), "targetType": kind}),
    )
}

/// `releases.md`: every supported release, oldest first.
pub(super) fn releases_page(d: &Description) -> String {
    let versions = &d.versions;
    let documents = older_release(d).map_or_else(String::new, |(documented, _)| {
        format!(
            " This reference documents release {}.",
            release_code(documented)
        )
    });
    let mut out = format!(
        "# Releases\n\nThe current release is {}.{documents} A client names the release it was built for in the {} header.\n\n| Release | Follows | Sunset | Changes |\n|---|---|---|---|\n",
        release_code(string(&versions["current"])),
        code(string(&versions["carrier"]["name"]))
    );
    for release in list(&versions["releases"]) {
        let name = string(&release["name"]);
        out.push_str(&format!(
            "| {}{} | {} | {} | {} |\n",
            release_link(name, ""),
            if release["current"] == true {
                " **Current**"
            } else {
                ""
            },
            release["from"]
                .as_str()
                .map_or_else(|| "—".to_owned(), release_code),
            release["sunset"]
                .as_str()
                .map_or_else(|| "—".to_owned(), release_code),
            list(&release["changes"]).len()
        ));
    }
    out.push('\n');
    out
}

/// A release's changelog: its migration's documentation, and each change
/// with what a client of the release before it sees instead.
pub(super) fn release_page(d: &Description, release: &Value) -> String {
    let name = string(&release["name"]);
    let mut out = format!("# Release {}\n\n", heading(name));
    let mut facts = Vec::new();
    if release["current"] == true {
        facts.push("The current release.".to_owned());
    }
    match release["from"].as_str() {
        Some(from) => facts.push(format!("Follows {}.", release_link(from, "../"))),
        None => facts.push("The oldest supported release.".to_owned()),
    }
    if let Some(sunset) = release["sunset"].as_str() {
        facts.push(format!("Supported until {}.", release_code(sunset)));
    }
    out.push_str(&format!("{}\n\n", facts.join(" ")));
    if !string(&release["documentation"]["html"]).is_empty() {
        out.push_str(&docs(release));
    }
    if !string(&release["sunsetDocumentation"]["html"]).is_empty() {
        out.push_str(&format!(
            "## Sunset\n\n{}",
            docs(&json_doc(&release["sunsetDocumentation"]))
        ));
    }
    if !list(&release["retired"]).is_empty() {
        let retired: Vec<String> = list(&release["retired"])
            .iter()
            .map(|id| code(&label(string(id))))
            .collect();
        out.push_str(&format!(
            "## Retired operations\n\nThe release after this one dropped them, so this release and those before it no longer serve them: {}.\n\n",
            retired.join(", ")
        ));
    }
    out.push_str(&upgrading(d, name));
    let Some(from) = release["from"].as_str() else {
        return out;
    };
    out.push_str("## Changes\n\n");
    if list(&release["changes"]).is_empty() {
        out.push_str("No change a client of the release before it would notice.\n\n");
    }
    for change in list(&release["changes"]) {
        out.push_str(&change_section(d, change, from));
    }
    out
}

/// A release page's links to the upgrade guides that start from it.
fn upgrading(d: &Description, name: &str) -> String {
    let releases = list(&d.versions["releases"]);
    let guides: Vec<String> = upgrade::pairs(d)
        .into_iter()
        .filter(|(from, _)| string(&releases[*from]["name"]) == name)
        .map(|(_, to)| {
            let target = string(&releases[to]["name"]);
            link(
                &format!("to {target}"),
                &upgrade::href(d, name, target, "src/releases"),
            )
        })
        .collect();
    if guides.is_empty() {
        return String::new();
    }
    let whose = if upgrade::here(d) {
        ""
    } else {
        ", in the current release's reference"
    };
    format!(
        "## Upgrading\n\nWhat a client of this release meets when it moves to a newer one, and what was added since{whose}: {}.\n\n",
        guides.join(", ")
    )
}

/// A documentation object as an item's `documentation`, for [`docs`].
pub(super) fn json_doc(documentation: &Value) -> Value {
    serde_json::json!({ "documentation": documentation })
}

/// One change: what it did, its documentation, and what a client of
/// `from`, the release before, sees instead.
pub(super) fn change_section(d: &Description, change: &Value, from: &str) -> String {
    let clients = format!("Clients of {}", release_code(from));
    let older = &change["older"];
    let member = || {
        let id = format!("{}${}", string(&change["shape"]), string(&change["member"]));
        element(d, &Value::String(id))
    };
    let route = |method: &Value, uri: &Value| code(&format!("{} {}", string(method), string(uri)));
    let (title, instead) = match string(&change["kind"]) {
        "rename" => (
            format!("Renamed {}", member()),
            format!("{clients} call it {}.", code(string(&older["member"]))),
        ),
        "require" => (
            format!("Required {}", member()),
            if older["filled"] == "default" {
                format!(
                    "{clients} may leave it out: the service uses {}.",
                    // A string default is model text: inert in code, as a
                    // release name is.
                    release_code(&older["default"].to_string())
                )
            } else {
                format!("{clients} may leave it out: the service fills it in.")
            },
        ),
        "addEnumValue" => (
            format!(
                "Added {} to {}",
                code(string(&change["value"])),
                element(d, &change["shape"])
            ),
            format!(
                "{clients} receive {} instead.",
                code(string(&older["value"]))
            ),
        ),
        "addError" => {
            let members: Vec<String> = list(&older["members"])
                .iter()
                .map(|m| {
                    format!(
                        "{} from {}",
                        code(string(&m["member"])),
                        code(string(&m["from"]))
                    )
                })
                .collect();
            (
                format!(
                    "{} can return {}",
                    element(d, &change["operation"]),
                    element(d, &change["error"])
                ),
                format!(
                    "{clients} receive {} instead{}.",
                    element(d, &older["error"]),
                    if members.is_empty() {
                        String::new()
                    } else {
                        format!(", with {}", members.join(", "))
                    }
                ),
            )
        }
        "move" => (
            format!(
                "Moved {} to {}",
                element(d, &change["operation"]),
                route(&change["method"], &change["uri"])
            ),
            format!("{clients} call {}.", route(&older["method"], &older["uri"])),
        ),
        "reshape" => {
            let replaced: Vec<String> = list(&change["members"])
                .iter()
                .map(|m| code(string(m)))
                .collect();
            let definition = &older["shapes"][string(&older["shape"])];
            (
                format!("Reshaped {}", element(d, &change["shape"])),
                format!(
                    "{} became {}. {clients} use the older definition:\n\n{}",
                    replaced.join(", "),
                    code(string(&change["into"])),
                    members(d, list(&definition["members"]).iter().cloned(), None).trim_end()
                ),
            )
        }
        "retype" => (
            format!("Retyped {} to {}", member(), type_of(d, &change["target"])),
            format!(
                "{clients} use {}, converted {}.",
                if older["member"].is_null() {
                    "an older type".to_owned()
                } else {
                    target(d, &older["member"])
                },
                if change["by"] == "hook" {
                    "by the service's hook"
                } else {
                    "by a declared conversion"
                }
            ),
        ),
        "removeOperation" => (
            format!("Removed {}", code(&label(string(&change["operation"])))),
            format!(
                "{clients} can still call it: {}.",
                route(&older["operation"]["method"], &older["operation"]["uri"])
            ),
        ),
        "behavior" => (
            format!(
                "Changed how {} behaves: {}",
                element(d, &change["operation"]),
                code(string(&change["name"]))
            ),
            String::new(),
        ),
        kind => (format!("Changed ({})", code(kind)), String::new()),
    };
    let mut out = format!("### {title}\n\n");
    if !string(&change["documentation"]["html"]).is_empty() {
        out.push_str(&docs(change));
    }
    if !instead.is_empty() {
        out.push_str(&format!("{instead}\n\n"));
    }
    out
}
