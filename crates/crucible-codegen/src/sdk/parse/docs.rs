use super::{
    COMMON_KEYS, Channel, Common, Context, Docs, DocsSchemas, Table, audience, boolean, channel,
    common, merge, output, string,
};

/// `[docs]`'s own keys; of the common keys it takes [`DOCS_COMMON_KEYS`].
const DOCS_KEYS: &[&str] = &[
    "package", "audience", "schemas", "openapi", "endpoint", "out", "version", "channel",
];

/// The common keys a reference package has a use for. The others describe
/// a client package (a README it ships, its authors, its keywords).
const DOCS_COMMON_KEYS: &[&str] = &[
    "provenance",
    "description",
    "repository",
    "homepage",
    "license",
    "private",
];

/// `[docs]`: the API reference package (docs/sdk-releases.md, "Release the
/// API reference").
pub(crate) fn docs(context: &mut Context<'_>, table: &Table, defaults: &Common) -> Option<Docs> {
    let at = |key: &str| format!("docs.{key}");
    for key in table.keys() {
        let key = key.as_str();
        if COMMON_KEYS.contains(&key) && !DOCS_COMMON_KEYS.contains(&key) {
            context.error(
                &at(key),
                format!("the reference package takes no `{key}`; it describes a client package"),
            );
        } else if !DOCS_KEYS.contains(&key) && !DOCS_COMMON_KEYS.contains(&key) {
            context.error(&at(key), "unknown key");
        }
    }
    let package = match table.get("package") {
        Some(value) => string(context, &at("package"), value).filter(|name| {
            let valid = npm_name(name);
            if !valid {
                context.error(
                    &at("package"),
                    format!("{name:?} is not an npm package name such as \"@scope/api-reference\""),
                );
            }
            valid
        }),
        None => {
            context.error(
                "docs",
                "set `package`: the npm package the reference is released as",
            );
            None
        }
    };
    let audience = audience(context, table, &at("audience"));
    let schemas = match table.get("schemas") {
        None => DocsSchemas::Inline,
        Some(value) => match string(context, &at("schemas"), value).as_deref() {
            Some("shared") => DocsSchemas::Shared,
            Some("omit") => DocsSchemas::Omit,
            Some("inline") | None => DocsSchemas::Inline,
            Some(other) => {
                context.error(
                    &at("schemas"),
                    format!("{other:?} is not \"inline\", \"shared\" or \"omit\""),
                );
                DocsSchemas::Inline
            }
        },
    };
    let openapi = table
        .get("openapi")
        .and_then(|value| boolean(context, &at("openapi"), value))
        .unwrap_or(false);
    // The server URL the OpenAPI document names: published, so it carries
    // no credential, like an SDK's endpoint.
    let endpoint = table
        .get("endpoint")
        .and_then(|value| string(context, &at("endpoint"), value))
        .filter(
            |endpoint| match crucible_codegen_common::metadata::url_problem(endpoint) {
                Some(problem) => {
                    context.error(&at("endpoint"), problem);
                    false
                }
                None => true,
            },
        );
    if table.contains_key("endpoint") && !openapi {
        context.error(
            &at("endpoint"),
            "names the server of openapi.json; set `openapi = true` with it",
        );
    }
    let (out, version) = output(context, table, "docs");
    let channel = table
        .get("channel")
        .and_then(|value| channel(context, &at("channel"), value, None))
        .filter(|channel| {
            let npm = matches!(channel, Channel::Npm { .. });
            if !npm {
                context.error(
                    &at("channel"),
                    "the reference is released as an npm package: name an `npm` registry",
                );
            }
            npm
        });
    let metadata = merge(common(context, "docs", table), defaults.clone());
    // As for an SDK: private or internal content never defaults to, or
    // reaches, a public registry.
    if metadata.private {
        match &channel {
            None if !table.contains_key("channel") => context.error(
                &at("channel"),
                "a private reference names its channel, so it never reaches a public registry by default",
            ),
            Some(channel) if channel.is_public() => context.error(
                &at("channel"),
                "a private reference never goes to a public registry",
            ),
            Some(Channel::Npm {
                access: Some(access),
                ..
            }) if access == "public" => context.error(
                &at("channel.access"),
                "a private reference is never published with npm access \"public\"",
            ),
            _ => {}
        }
    }
    if audience == crucible_ir::Audience::Internal
        && channel.as_ref().is_some_and(Channel::is_public)
    {
        context.error(
            &at("channel"),
            "an internal-audience reference never goes to a public registry",
        );
    }
    Some(Docs {
        package: package?,
        audience,
        schemas,
        out: out?,
        version,
        openapi,
        endpoint,
        description: metadata.description,
        repository: metadata.repository,
        homepage: metadata.homepage,
        license: metadata.license,
        private: metadata.private,
        provenance: metadata.provenance,
        channel,
    })
}

/// An npm package name: `name` or `@scope/name`, each part lowercase
/// letters, digits, `-`, `.` and `_`, starting with a letter or digit.
fn npm_name(name: &str) -> bool {
    let part = |part: &str| {
        part.bytes()
            .next()
            .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
            && part.bytes().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"-._".contains(&byte)
            })
    };
    name.len() <= 214
        && match name.strip_prefix('@') {
            Some(scoped) => scoped
                .split_once('/')
                .is_some_and(|(scope, name)| part(scope) && part(name)),
            None => part(name),
        }
}
