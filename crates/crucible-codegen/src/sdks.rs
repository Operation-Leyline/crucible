//! `crucible.sdks/1` (docs/docs.md): each declared SDK's public surface,
//! named by the generator that emits it, with the client-target settings
//! `crucible-sdk.toml` resolves to. A documentation site renders SDK
//! snippets from it beside `describe.json` instead of re-deriving each
//! language's casing, collision suffixes, type mapping, package names,
//! endpoint and default middleware.

use crucible_codegen_common::provenance::Provenance;
use crucible_ir::Audience;
use crucible_ir::ir::Service;
use serde_json::{Value, json};

use crate::sdk::{Channel, Endpoint, Sdk, SdkFile};

mod http;

/// The contract's `format`.
pub const FORMAT: &str = "crucible.sdks/1";

/// Its file name beside `describe.json` in a documentation output.
pub const FILE_NAME: &str = "sdks.json";

/// The endpoint a client generated from `endpoint = { env = "NAME" }`
/// is described with. A released SDK always has its endpoint generated in
/// (`crucible sdk generate` and `build` refuse an unset variable), so its
/// snippets construct the client without one; which URL it holds is the
/// deployment's, never the description's, so the environment is not read.
const PLACEHOLDER_ENDPOINT: &str = "https://endpoint.invalid";

/// The SDKs a reference for `audience` describes: every SDK for an
/// internal reference, and only external SDKs for an external one, so an
/// external page never names an internal SDK's operations.
pub fn visible_in(file: &SdkFile, audience: Audience) -> Vec<&Sdk> {
    file.sdks
        .values()
        .filter(|sdk| audience == Audience::Internal || sdk.audience == Audience::External)
        .collect()
}

/// Those of `selected` that are lines of `service`'s release (decision
/// 76): the SDKs whose `api_version` names it, and those without one when
/// it is the current release (`service` may itself be a line). A reference
/// for a release describes these, so its snippets name the types and
/// operations its pages do.
pub fn lines_of<'a>(service: &Service, selected: &[&'a Sdk]) -> Vec<&'a Sdk> {
    let release = crucible_ir::versions::current_name(service);
    let current = crucible_ir::versions::line_current(service);
    let current = crucible_ir::versions::current_name(current.as_ref().unwrap_or(service));
    selected
        .iter()
        .copied()
        .filter(|sdk| sdk.api_version.as_deref().unwrap_or(current) == release)
        .collect()
}

/// The `crucible.sdks/1` document for `selected` SDKs of `file` (read with
/// [`crate::sdk::load`]: no environment), generated from `service` (the
/// full lowered model, or a line of it; each SDK is described from its own
/// release's line and projects its own audience, and the raw request is
/// `service`'s). An
/// `endpoint = { env = "NAME" }` is recorded by its variable's name, with a
/// null `endpoint`. Every SDK that cannot be described is reported, in one
/// error. Deterministic: the same file and model give the same bytes.
pub fn document(file: &SdkFile, service: &Service, selected: &[&Sdk]) -> Result<Value, String> {
    document_at(file, service, selected, &Versions::new())
}

/// The released version of each SDK, by its `[sdk.<name>]`: what a
/// documentation site's install steps should name.
pub type Versions = std::collections::BTreeMap<String, String>;

/// [`document`], describing each SDK named in `versions` as released at
/// that version: its guide installs that version from its release channel
/// (a Git channel's tag for it). An SDK `versions` leaves out is described
/// as a development package, which names no release. `crucible-sdk.toml`'s
/// own `version` is a floor a release may raise, so it is never assumed. A
/// version for an SDK the file does not declare is refused.
pub fn document_at(
    file: &SdkFile,
    service: &Service,
    selected: &[&Sdk],
    versions: &Versions,
) -> Result<Value, String> {
    document_with_provenance(file, service, selected, versions, Provenance::Full)
}

fn document_with_provenance(
    file: &SdkFile,
    service: &Service,
    selected: &[&Sdk],
    versions: &Versions,
    provenance: Provenance,
) -> Result<Value, String> {
    let unknown: Vec<_> = versions
        .keys()
        .filter(|name| !file.sdks.contains_key(*name))
        .map(String::as_str)
        .collect();
    if !unknown.is_empty() {
        return Err(format!(
            "{} declares no SDK named {}",
            file.path.display(),
            unknown.join(", ")
        ));
    }
    if let Some(declared) = &file.service
        && *declared != service.id.to_string()
    {
        return Err(format!(
            "{} declares SDKs for {declared}, not {}",
            file.path.display(),
            service.id
        ));
    }
    // Each SDK is described from its own line, found from the current
    // model whichever release `service` is.
    let current = crucible_ir::versions::line_current(service);
    let current = current.as_ref().unwrap_or(service);
    let mut sdks = serde_json::Map::new();
    let mut errors = Vec::new();
    for sdk in selected {
        let version = versions.get(&sdk.name).map(String::as_str);
        match sdk
            .model(current)
            .and_then(|line| entry(file, &line, sdk, version, provenance))
        {
            Ok(entry) => {
                sdks.insert(sdk.name.clone(), entry);
            }
            Err(error) => errors.push(error),
        }
    }
    if !errors.is_empty() {
        return Err(errors.join("\n"));
    }
    // The raw request beside the SDKs: at the widest audience they
    // describe, with the headers their default middleware adds.
    let audience = if selected
        .iter()
        .any(|sdk| sdk.audience == Audience::Internal)
    {
        Audience::Internal
    } else {
        Audience::External
    };
    let mut middleware: Vec<(String, String)> = sdks
        .values()
        .filter_map(|entry| entry["middleware"].as_array())
        .flatten()
        .flat_map(|m| {
            let name = m["name"].as_str().unwrap_or_default().to_owned();
            m["headers"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(move |header| (name.clone(), header.to_owned()))
        })
        .collect();
    middleware.sort();
    middleware.dedup();
    // The raw request is the described SDKs' release when they share one,
    // so it sends what they send (an older line's routes, names and
    // release); SDKs of several releases get `service`'s.
    let release = crucible_ir::versions::current_name(service);
    let current_release = crucible_ir::versions::current_name(current);
    let mut releases = selected
        .iter()
        .map(|sdk| sdk.api_version.as_deref().unwrap_or(current_release));
    let shared = releases
        .next()
        .filter(|first| releases.all(|other| other == *first));
    // The endpoint the raw request's guide exports: the one the described
    // SDKs call, where those that name one agree.
    let mut endpoints: Vec<&str> = sdks
        .values()
        .filter_map(|entry| entry["endpoint"].as_str())
        .collect();
    endpoints.sort_unstable();
    endpoints.dedup();
    let endpoint = match endpoints[..] {
        [endpoint] => Some(endpoint),
        _ => None,
    };
    let http = match shared {
        Some(shared) if shared != release => {
            let line = crucible_ir::versions::line(current, shared)
                .map_err(|diagnostics| diagnostics.to_string())?;
            http::document(&line, audience, &middleware, endpoint)?
        }
        _ => http::document(service, audience, &middleware, endpoint)?,
    };
    Ok(crate::sdk::canonical(&json!({
        "format": FORMAT,
        "service": service.id.to_string(),
        "sdks": sdks,
        "http": http,
        // The other releases' SDKs, which `file` fills for a reference.
        "lines": {},
    })))
}

/// The document as pretty JSON with sorted keys and a final newline.
pub fn render(document: &Value) -> String {
    let mut text = serde_json::to_string_pretty(document).expect("JSON serializes");
    text.push('\n');
    text
}

/// `sdks.json` for a reference at `audience` of `service`'s release: the
/// [`document`] of the SDKs [`visible_in`] it that are [`lines_of`] it,
/// with `lines` naming the audience's SDKs of every other release, by
/// release, so a site that renders one release's reference knows the
/// other lines exist.
pub fn file(file: &SdkFile, service: &Service, audience: Audience) -> Result<crate::File, String> {
    file_at(file, service, audience, &Versions::new())
}

/// [`file`] with each SDK's released version ([`document_at`]). A version
/// may name any SDK the file declares, whichever reference describes it.
pub fn file_at(
    file: &SdkFile,
    service: &Service,
    audience: Audience,
    versions: &Versions,
) -> Result<crate::File, String> {
    file_with_provenance(file, service, audience, versions, Provenance::Full)
}

pub(crate) fn file_with_provenance(
    file: &SdkFile,
    service: &Service,
    audience: Audience,
    versions: &Versions,
    provenance: Provenance,
) -> Result<crate::File, String> {
    let visible = visible_in(file, audience);
    let described = lines_of(service, &visible);
    let mut document = document_with_provenance(file, service, &described, versions, provenance)?;
    let current = crucible_ir::versions::line_current(service);
    let current = crucible_ir::versions::current_name(current.as_ref().unwrap_or(service));
    let mut lines: std::collections::BTreeMap<&str, Vec<&str>> = std::collections::BTreeMap::new();
    for sdk in visible
        .iter()
        .filter(|sdk| !described.iter().any(|d| d.name == sdk.name))
    {
        lines
            .entry(sdk.api_version.as_deref().unwrap_or(current))
            .or_default()
            .push(&sdk.name);
    }
    document["lines"] = json!(lines);
    Ok(crate::File {
        path: FILE_NAME.into(),
        contents: render(&document),
    })
}

fn entry(
    file: &SdkFile,
    service: &Service,
    sdk: &Sdk,
    version: Option<&str>,
    provenance: Provenance,
) -> Result<Value, String> {
    let mut sdk = sdk.clone();
    if provenance == Provenance::Minimal {
        sdk.metadata.provenance = Provenance::Minimal;
    }
    let endpoint_env = match &sdk.options.endpoint {
        Some(Endpoint::Env { name, .. }) => Some(name.clone()),
        _ => None,
    };
    if endpoint_env.is_some() {
        sdk.options.endpoint = Some(Endpoint::Url(PLACEHOLDER_ENDPOINT.into()));
    }
    // The README and license are package contents, not names: describing
    // needs neither file.
    sdk.metadata.readme = None;
    sdk.metadata.agents = None;
    sdk.metadata.license_file = None;
    let client = sdk
        .client(file, version)
        .map_err(|error| format!("sdk.{}: {error}", sdk.name))?;
    let mut surface = client
        .surface(service, sdk.audience)
        .map_err(|diagnostics| {
            format!(
                "sdk.{}:
{diagnostics}",
                sdk.name
            )
        })?;
    if endpoint_env.is_some() {
        surface.endpoint = None;
    }
    let mut entry = serde_json::to_value(&surface).expect("a surface is JSON data");
    let object = entry.as_object_mut().expect("a surface is an object");
    object.insert("name".into(), json!(sdk.name));
    object.insert(
        "audience".into(),
        json!(match sdk.audience {
            Audience::External => "external",
            Audience::Internal => "internal",
        }),
    );
    object.insert("endpointEnv".into(), json!(endpoint_env));
    // Whether the description is of a release: with a version named for
    // it, the guide's install steps fetch that release. Without one it
    // describes a development build, whose version is on no registry, so a
    // site shows its steps only as how the package is built, not installed.
    object.insert("released".into(), json!(version.is_some()));
    let public = sdk.audience == Audience::External
        && !sdk.metadata.private
        && match &sdk.channel {
            Some(Channel::Npm { url, access, .. }) => {
                crucible_codegen_common::metadata::is_public_npm_channel(
                    url,
                    access.as_deref(),
                    &surface.package.name,
                )
            }
            Some(Channel::Git { .. }) => true,
            Some(channel @ (Channel::Pypi { .. } | Channel::Cargo { .. })) => channel.is_public(),
            None => false,
        };
    object.insert("public".into(), json!(public));
    Ok(entry)
}
