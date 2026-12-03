//! Native Dart client generation from the lowered IR.
//!
//! Exact value codecs are shared by the native and JavaScript Dart backends.

mod client;
mod error_docs;
mod links;
mod models;
mod permissions;
mod roles;
mod snippet;
mod surface;
use crucible_ir::Diagnostics;
use crucible_ir::ShapeId;
use crucible_ir::ir::{Operation, Service, Shape, SimpleKind};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub const JSON_RUNTIME: &str = include_str!("../runtime/json.dart");
pub const TIMESTAMP_RUNTIME: &str = include_str!("../runtime/timestamp.dart");
pub const CODEC_RUNTIME: &str = include_str!("../runtime/codec.dart");
pub const ERROR_RUNTIME: &str = include_str!("../runtime/errors.dart");
pub const DESCRIBE_RUNTIME: &str = include_str!("../runtime/describe.dart");

pub use surface::{guide_document, surface};

pub struct Options {
    pub package_name: String,
    pub package_version: String,
    pub endpoint: Option<String>,
    /// Description, URLs, license, authors, README, AGENTS.md, keywords,
    /// `private` and the release channel: the generated README and
    /// AGENTS.md use the README, AGENTS.md, URLs, `private` and channel.
    pub metadata: crucible_codegen_common::PackageMetadata,
}
pub struct File {
    pub path: String,
    pub contents: String,
}

/// The client class: the service name plus `Client`.
fn client_name(service: &Service) -> String {
    format!("{}Client", service.id.name())
}
/// An operation's method on the client.
fn operation_method(op: &Operation) -> String {
    field(&method(op.name()))
}
/// The method streaming every page of a paginated operation's `method`.
fn pages_method(method: &str) -> String {
    format!("{method}Pages")
}
fn literal(value: &str) -> String {
    crucible_codegen_common::quoted(value).replace('$', "\\$")
}
fn method(value: &str) -> String {
    let mut chars = value.chars();
    format!(
        "{}{}",
        chars.next().expect("name").to_ascii_lowercase(),
        chars.as_str()
    )
}
fn enum_constant(value: &str) -> String {
    if !value.contains('_') && value.chars().any(|c| c.is_ascii_lowercase()) {
        return field(&method(value));
    }
    let mut result = String::new();
    for (index, word) in value.split('_').filter(|word| !word.is_empty()).enumerate() {
        let word = word.to_ascii_lowercase();
        result.push_str(&if index == 0 {
            word
        } else {
            models::variant(&word)
        });
    }
    field(&result)
}
fn field(value: &str) -> String {
    if [
        "abstract",
        "as",
        "assert",
        "async",
        "await",
        "base",
        "break",
        "case",
        "catch",
        "class",
        "const",
        "continue",
        "covariant",
        "default",
        "deferred",
        "do",
        "dynamic",
        "else",
        "enum",
        "export",
        "extends",
        "extension",
        "external",
        "factory",
        "false",
        "final",
        "finally",
        "for",
        "Function",
        "get",
        "hide",
        "if",
        "implements",
        "import",
        "in",
        "interface",
        "is",
        "late",
        "library",
        "mixin",
        "new",
        "null",
        "of",
        "on",
        "operator",
        "part",
        "required",
        "rethrow",
        "return",
        "sealed",
        "set",
        "show",
        "static",
        "super",
        "switch",
        "sync",
        "this",
        "throw",
        "true",
        "try",
        "type",
        "typedef",
        "var",
        "void",
        "when",
        "while",
        "with",
        "yield",
        "toWire",
        "fromWire",
        "metadata",
        "runtimeType",
        "hashCode",
        "toString",
        "noSuchMethod",
        "core",
        "typed",
        "json",
        "stamp",
        "wire",
        "describe",
        "errors",
    ]
    .contains(&value)
        || value.starts_with('_')
    {
        format!("{}Value", value.trim_start_matches('_'))
    } else {
        value.to_owned()
    }
}
fn ty(service: &Service, id: &ShapeId) -> String {
    match service.shape(id).expect("shape") {
        Shape::Unit { .. } => "Unit".into(),
        Shape::Simple(s) => match s.kind {
            SimpleKind::BigInteger => "core.BigInt",
            SimpleKind::BigDecimal => "json.BigDecimal",
            SimpleKind::String => "core.String",
            SimpleKind::Boolean => "core.bool",
            SimpleKind::Byte | SimpleKind::Short | SimpleKind::Integer => "core.int",
            SimpleKind::Long => "core.BigInt",
            SimpleKind::Float | SimpleKind::Double => "core.double",
            SimpleKind::Blob => "typed.Uint8List",
            SimpleKind::Timestamp => "stamp.Timestamp",
            SimpleKind::Document => "json.JsonValue",
        }
        .into(),
        _ => service.name_of(id).into(),
    }
}

/// Emit typed model declarations; package assembly and naming diagnostics are
/// applied by the client generator before this stage.
pub fn emit_models(service: &Service) -> String {
    models::emit(service)
}

fn identifier(value: &str) -> bool {
    value.starts_with(|c: char| c.is_ascii_alphabetic())
        && value.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}
fn diagnose(service: &Service, options: &Options) -> Diagnostics {
    let mut result = Diagnostics::default();
    if !identifier(&options.package_name)
        || options.package_name.chars().any(|c| c.is_ascii_uppercase())
    {
        result.push(
            &service.id,
            "Dart package name must be a lowercase identifier",
        );
    }
    let mut names = BTreeSet::from_iter(
        [
            "core",
            "typed",
            "json",
            "stamp",
            "wire",
            "describe",
            "errors",
            "Unit",
            "decodeModel",
            "decodeError",
            "Client",
            "ClientConfig",
            "Field",
            "Timestamp",
            "JsonValue",
            "JsonNumber",
            "BigDecimal",
            "HttpTransport",
            "HttpRequest",
            "HttpResponse",
            "DefaultHttpTransport",
            "CancellationToken",
            "CancelledException",
            "ServiceError",
            "ErrorMetadata",
            "UnknownServiceError",
            "NetworkException",
            "TokenProvider",
            "Middleware",
            "context",
            "value",
            "object",
            "target",
            "key",
            "item",
            "entry",
            "other",
        ]
        .map(str::to_string),
    );
    if has_streams(service) {
        names.extend(
            [
                "ResponseStream",
                "StreamProtocolError",
                "StreamingHttpTransport",
                "StreamingHttpResponse",
            ]
            .map(str::to_owned),
        );
    }
    let exception = crucible_codegen_common::service_exception_name(service);
    if !names.insert(exception.clone()) {
        result.push(
            &service.id,
            format!("service exception `{exception}` collides with a Dart runtime export"),
        );
    }
    names.insert(client_name(service));
    let mut aliases = BTreeMap::new();
    for (id, shape) in &service.shapes {
        if matches!(shape, Shape::Simple(_) | Shape::Unit { .. }) {
            continue;
        }
        let name = service.name_of(id);
        if !identifier(name) || field(name) != name || !names.insert(name.into()) {
            result.push(id, "invalid or colliding Dart model name");
        }
        match shape {
            Shape::Structure(s) => {
                let mut members = BTreeSet::new();
                for member in &s.members {
                    let member_name = field(&member.name);
                    if !identifier(&member_name)
                        || member_name == name
                        || !members.insert(member_name.clone())
                        || (member.optional_on_client()
                            && (!members.insert(format!("{member_name}Presence"))
                                || !members.insert(format!("_{member_name}"))
                                || !members.insert(format!("_{member_name}Presence"))))
                    {
                        result.push(&id.with_member(&member.name), "Dart member name collision");
                    }
                }
            }
            Shape::Union(s) => {
                for suffix in std::iter::once("UnknownVariant".to_string())
                    .chain(s.members.iter().map(|m| models::variant(&m.name)))
                {
                    if !names.insert(format!("{name}{suffix}")) {
                        result.push(id, "Dart union variant class collision");
                    }
                }
            }
            Shape::Enum(_) | Shape::IntEnum(_) => {
                let mut values = BTreeSet::from_iter(
                    [
                        name,
                        "value",
                        "toWire",
                        "hashCode",
                        "runtimeType",
                        "toString",
                        "noSuchMethod",
                    ]
                    .map(str::to_string),
                );
                let constants = match shape {
                    Shape::Enum(e) => e.values.iter().map(|value| &value.name).collect::<Vec<_>>(),
                    Shape::IntEnum(e) => e.values.iter().map(|value| &value.name).collect(),
                    _ => unreachable!(),
                };
                for value in constants {
                    let constant = enum_constant(value);
                    if !identifier(&constant) || !values.insert(constant) {
                        result.push(id, "invalid or colliding Dart enum constant");
                    }
                }
            }
            Shape::List(l) => {
                aliases.insert(id, &l.member.target);
            }
            Shape::Map(m) => {
                aliases.insert(id, &m.value.target);
            }
            _ => {}
        }
    }
    for id in aliases.keys() {
        let mut next = *id;
        let mut seen = BTreeSet::new();
        while let Some(target) = aliases.get(next) {
            if target == id {
                result.push(
                    id,
                    "Dart cannot represent a recursive collection type alias",
                );
                break;
            }
            if !seen.insert(target) {
                break;
            }
            next = target;
        }
    }
    let mut methods = BTreeSet::from_iter(["Client", "close"].map(str::to_string));
    methods.insert(client_name(service));
    for op in &service.operations {
        if matches!(op.method.as_str(), "GET" | "HEAD")
            && (!op.request.body.is_empty() || op.request.payload.is_some())
        {
            result.push(
                &op.id,
                "Dart browser transport cannot send a GET or HEAD body",
            );
        }
        let name = operation_method(op);
        if !identifier(&name) {
            result.push(&op.id, "invalid Dart operation name");
        }
        let pages = op.paginated.is_some().then(|| pages_method(&name));
        for method in std::iter::once(name).chain(pages) {
            if !methods.insert(method) {
                result.push(&op.id, "Dart operation name collision");
            }
        }
    }
    result
}

fn has_streams(service: &Service) -> bool {
    service
        .operations
        .iter()
        .any(|op| op.response_mode == crucible_ir::ir::ResponseMode::ServerStream)
}

pub fn capabilities() -> crucible_ir::Capabilities {
    use crucible_ir::Feature;
    crucible_ir::Capabilities::new([
        Feature::GreedyLabels,
        Feature::IntEnum,
        Feature::BigInteger,
        Feature::BigDecimal,
        Feature::NonBlobPayload,
        Feature::ErrorPayload,
        Feature::MediaTypeHeaders,
        Feature::Sparse,
        Feature::Clearable,
        Feature::ErrorDocumentation,
        Feature::VersionHeader,
        Feature::UnversionedRequired,
        Feature::ServerStreaming,
    ])
}

pub fn emit(service: &Service, options: &Options) -> Result<Vec<File>, Diagnostics> {
    service.require_capabilities(&capabilities())?;
    crucible_codegen_common::check_service_exception_name(service)?;
    let mut diagnostics = diagnose(service, options);
    error_docs::check(service, &mut diagnostics);
    permissions::check(service, &options.package_name, &mut diagnostics);
    roles::check(service, &options.package_name, &mut diagnostics);
    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }
    let schema =
        serde_json::to_string(&crucible_codegen_common::schema(service, field)).expect("schema");
    let provenance = serde_json::to_string_pretty(&serde_json::json!({
        "generatorVersion": env!("CARGO_PKG_VERSION"), "service": service.id.to_string(),
        "serviceVersion": service.version, "packageVersion": options.package_version,
        "schemaSha256": format!("{:x}", Sha256::digest(schema.as_bytes()))
    }))
    .expect("provenance");
    let manifest = serde_json::to_string_pretty(&serde_json::json!({
        "name": options.package_name, "version": options.package_version,
        "description": format!("Generated {} client", service.name_of(&service.id)),
        "environment": {"sdk": ">=3.6.2 <4.0.0"},
        "dependencies": {"http": "^1.6.0"}
    }))
    .expect("manifest");
    let stream_export = if has_streams(service) {
        "export 'src/runtime/response_stream.dart' show ResponseStream, StreamProtocolError, StreamingHttpTransport, StreamingHttpResponse;\n"
    } else {
        ""
    };
    let mut files = vec![
        File {
            path: "pubspec.yaml".into(),
            contents: manifest,
        },
        File {
            path: "crucible.json".into(),
            contents: provenance,
        },
        File {
            path: "lib/src/schema.dart".into(),
            contents: format!(
                "// Generated by Crucible. DO NOT EDIT.\nconst schemaSource = {};\n",
                literal(&schema)
            ),
        },
        File {
            path: "lib/src/models.dart".into(),
            contents: models::emit(service),
        },
        File {
            path: "lib/src/client.dart".into(),
            contents: client::emit(service, options),
        },
        File {
            path: format!("lib/{}.dart", options.package_name),
            contents: format!(
                "export 'src/client.dart';\nexport 'src/models.dart' hide decodeModel, decodeError;\nexport 'src/runtime/config.dart';\nexport 'src/runtime/codec.dart' show Field;\nexport 'src/runtime/json.dart' show JsonValue, JsonNumber, BigDecimal;\nexport 'src/runtime/timestamp.dart';\nexport 'src/runtime/errors.dart';\nexport 'src/runtime/cancellation.dart' show CancellationToken;\nexport 'src/runtime/transport.dart';\n{stream_export}"
            ),
        },
    ];
    for (name, contents) in [
        ("json", JSON_RUNTIME),
        ("timestamp", TIMESTAMP_RUNTIME),
        ("codec", CODEC_RUNTIME),
        ("errors", ERROR_RUNTIME),
        ("describe", DESCRIBE_RUNTIME),
        ("cancellation", include_str!("../runtime/cancellation.dart")),
        ("config", include_str!("../runtime/config.dart")),
        ("transport", include_str!("../runtime/transport.dart")),
        (
            "client_runtime",
            include_str!("../runtime/client_runtime.dart"),
        ),
        ("auth", include_str!("../runtime/auth.dart")),
    ] {
        let contents = if name == "client_runtime" && has_streams(service) {
            contents.replacen("typedef ErrorDecoder", "import 'response_stream.dart';\nimport 'stream_sse.dart' show validateStreamProfile;\nimport 'stream_transport.dart' show openNativeStream;\n\npart 'client_stream.dart';\n\ntypedef ErrorDecoder", 1)
        } else {
            contents.to_owned()
        };
        files.push(File {
            path: format!("lib/src/runtime/{name}.dart"),
            contents: error_docs::runtime(
                service,
                name,
                &crucible_codegen_common::service_exception_runtime(service, &contents),
            ),
        });
    }
    if has_streams(service) {
        for (name, contents) in [
            (
                "client_stream",
                include_str!("../runtime/client_stream.dart"),
            ),
            (
                "response_stream",
                include_str!("../runtime/response_stream.dart"),
            ),
            ("stream_sse", include_str!("../runtime/stream_sse.dart")),
            (
                "stream_transport",
                include_str!("../runtime/stream_transport.dart"),
            ),
            (
                "stream_platform_io",
                include_str!("../runtime/stream_platform_io.dart"),
            ),
            (
                "stream_platform_web",
                include_str!("../runtime/stream_platform_web.dart"),
            ),
        ] {
            files.push(File {
                path: format!("lib/src/runtime/{name}.dart"),
                contents: error_docs::runtime(
                    service,
                    name,
                    &crucible_codegen_common::service_exception_runtime(service, contents),
                ),
            });
        }
    }
    if let Some(contents) = permissions::emit(service) {
        files.push(File {
            path: permissions::LIBRARY.into(),
            contents,
        });
        files.push(File {
            path: "lib/src/runtime/permissions.dart".into(),
            contents: permissions::RUNTIME.into(),
        });
    }
    if let Some(contents) = roles::emit(service) {
        files.push(File {
            path: roles::LIBRARY.into(),
            contents,
        });
        files.push(File {
            path: "lib/src/runtime/roles.dart".into(),
            contents: roles::RUNTIME.into(),
        });
    }
    files.extend(package_docs(service, options));
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

/// The package's generated README (which pub shows as its page and
/// `dart doc` as its front page), its `AGENTS.md`, and dartdoc's
/// configuration.
fn package_docs(service: &Service, options: &Options) -> Vec<File> {
    use crucible_codegen_common::guide;
    let surface = surface::surface(service, options);
    let facts = snippet::guide(service, options);
    vec![
        File {
            path: guide::README.to_owned(),
            contents: guide::readme(service, &surface, &facts),
        },
        File {
            path: guide::AGENTS.to_owned(),
            contents: guide::agents(service, &surface, &facts),
        },
        File {
            path: "dartdoc_options.yaml".to_owned(),
            contents: snippet::DARTDOC_OPTIONS.to_owned(),
        },
    ]
}
