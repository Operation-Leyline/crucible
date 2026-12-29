use super::{Channel, Context, Language, Value, list, path_ok, path_value, string};

pub(super) fn channel(
    context: &mut Context<'_>,
    at: &str,
    value: &Value,
    language: Option<Language>,
) -> Option<Channel> {
    let Value::Table(table) = value else {
        context.error(
            at,
            "must be a table such as { git = \"..\" } or { npm = \"..\" }",
        );
        return None;
    };
    let kinds: Vec<&str> = ["npm", "git", "cargo", "pypi"]
        .into_iter()
        .filter(|kind| table.contains_key(*kind))
        .collect();
    let [kind] = kinds.as_slice() else {
        context.error(at, "names exactly one of `npm`, `git`, `cargo` or `pypi`");
        return None;
    };
    let allowed: &[&str] = match *kind {
        "npm" => &["npm", "access", "dist_tag"],
        "pypi" => &["pypi"],
        "git" => &["git", "install_url", "branch", "path", "tag", "adopt"],
        "cargo" => &["cargo"],
        _ => unreachable!("known channel kind"),
    };
    for key in table.keys().filter(|key| !allowed.contains(&key.as_str())) {
        context.error(
            &format!("{at}.{key}"),
            format!("a {kind} channel takes no `{key}`"),
        );
    }
    let optional = |context: &mut Context<'_>, key: &str| {
        table
            .get(key)
            .and_then(|value| string(context, &format!("{at}.{key}"), value))
    };
    // Every problem is reported before giving up on the channel.
    let mut valid = true;
    let url = string(context, &format!("{at}.{kind}"), &table[*kind]);
    if *kind == "cargo" {
        let registry = url?;
        if language.is_some_and(|language| language != Language::Rust) {
            context.error(
                &format!("{at}.cargo"),
                "a Cargo channel publishes Rust SDKs",
            );
        }
        if let Some(problem) =
            crucible_codegen_common::metadata::cargo_registry_name_problem(&registry)
        {
            context.error(&format!("{at}.cargo"), problem);
            return None;
        }
        return Some(Channel::Cargo { registry });
    }
    if *kind == "pypi" {
        let url = url?;
        if language.is_some_and(|language| language != Language::Python) {
            context.error(at, "a PyPI channel publishes Python SDKs");
        }
        let problems = [
            crucible_codegen_common::metadata::url_problem(&url),
            crucible_codegen_common::metadata::pypi_url_problem(&url),
        ];
        for problem in problems.into_iter().flatten() {
            context.error(&format!("{at}.pypi"), problem);
            valid = false;
        }
        return valid.then_some(Channel::Pypi { url });
    }
    if *kind == "npm" {
        if let Some(language) = language
            && language != Language::Ts
        {
            context.error(
                &format!("{at}.npm"),
                format!(
                    "an npm channel publishes TypeScript SDKs, not {}",
                    language.display()
                ),
            );
        }
        // A registry is an http(s) URL without credentials.
        if let Some(problem) = url
            .as_deref()
            .and_then(crucible_codegen_common::metadata::url_problem)
        {
            context.error(&format!("{at}.npm"), problem);
            valid = false;
        }
        let access = optional(context, "access");
        if let Some(access) = &access
            && !matches!(access.as_str(), "public" | "restricted")
        {
            context.error(
                &format!("{at}.access"),
                format!("{access:?} is not \"public\" or \"restricted\""),
            );
        }
        let dist_tag = optional(context, "dist_tag").unwrap_or_else(|| "latest".into());
        let url = url?;
        return valid.then_some(Channel::Npm {
            url,
            access,
            dist_tag,
        });
    }
    if let Some(problem) = url
        .as_deref()
        .and_then(crucible_codegen_common::metadata::credential_problem)
    {
        context.error(&format!("{at}.git"), problem);
        valid = false;
    }
    let install_url = optional(context, "install_url");
    if let Some(problem) = install_url
        .as_deref()
        .and_then(crucible_codegen_common::metadata::url_problem)
    {
        context.error(&format!("{at}.install_url"), problem);
        valid = false;
    }
    // The distribution repository's root is `.`; anything else stays inside it.
    let path = match table.get("path") {
        Some(Value::String(path)) if path == "." => Some(".".into()),
        Some(value) => path_value(context, &format!("{at}.path"), value),
        None => Some(".".into()),
    };
    let tag = optional(context, "tag").unwrap_or_else(|| "v{version}".into());
    if !tag.contains("{version}") {
        context.error(
            &format!("{at}.tag"),
            format!("{tag:?} has no {{version}}, so every release would take the same tag"),
        );
    }
    let adopt = table
        .get("adopt")
        .and_then(|value| list(context, &format!("{at}.adopt"), value))
        .unwrap_or_default()
        .into_iter()
        .filter(|path| path_ok(context, &format!("{at}.adopt"), path))
        .collect();
    let branch = optional(context, "branch").unwrap_or_else(|| "main".into());
    let (url, path) = (url?, path?);
    valid.then_some(Channel::Git {
        url,
        install_url,
        branch,
        path,
        tag,
        adopt,
    })
}
