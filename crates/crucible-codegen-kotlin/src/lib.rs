//! Kotlin Multiplatform models and coroutine clients.
mod docs;
mod models;
mod permissions;
mod roles;
mod snippet;
mod surface;

use crucible_ir::ir::{DocNotes, Operation, Service, Shape, SimpleKind};
use crucible_ir::{Diagnostics, ShapeId};
use docs::operation_kdoc;
pub(crate) use docs::{Links, code, kdoc, kdoc_linked};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
pub use surface::{guide_document, surface};

pub struct Options {
    pub group_id: String,
    pub artifact_id: String,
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
fn literal(text: &str) -> String {
    let mut result = String::from("\"");
    for ch in text.chars() {
        match ch {
            '\\' => result.push_str("\\\\"),
            '"' => result.push_str("\\\""),
            '$' => result.push_str("\\$"),
            '\n' => result.push_str("\\n"),
            '\r' => result.push_str("\\r"),
            '\t' => result.push_str("\\t"),
            // Line separators, a BOM and bidirectional controls are legal raw
            // but invisible in a diff.
            ch if ch.is_control()
                || crucible_codegen_common::bidi(ch)
                || matches!(ch, '\u{2028}' | '\u{2029}' | '\u{feff}') =>
            {
                result.push_str(&format!("\\u{:04x}", u32::from(ch)))
            }
            ch => result.push(ch),
        }
    }
    result.push('"');
    result
}
fn identifier(text: &str) -> bool {
    text != "_"
        && text.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}
fn keyword(text: &str) -> bool {
    [
        "as",
        "break",
        "class",
        "continue",
        "do",
        "else",
        "false",
        "for",
        "fun",
        "if",
        "in",
        "interface",
        "is",
        "null",
        "object",
        "package",
        "return",
        "super",
        "this",
        "throw",
        "true",
        "try",
        "typealias",
        "typeof",
        "val",
        "var",
        "when",
        "while",
    ]
    .contains(&text)
}
fn field(text: &str) -> String {
    if [
        "class",
        "message",
        "cause",
        "stackTrace",
        "suppressed",
        "localizedMessage",
        "errorName",
        "status",
        "requestId",
        "headers",
        "retryable",
        "throttling",
    ]
    .contains(&text)
    {
        format!("{text}Value")
    } else {
        text.into()
    }
}
fn method(text: &str) -> String {
    let mut chars = text.chars();
    format!(
        "{}{}",
        chars.next().expect("name").to_ascii_lowercase(),
        chars.as_str()
    )
}
/// The client class: the service name plus `Client`.
fn client_name(service: &Service) -> String {
    format!("{}Client", service.id.name())
}
/// The client method an operation has.
fn method_name(op: &Operation) -> String {
    method(op.name())
}
/// The page-walking method a `@paginated` operation has.
fn pages_method_name(op: &Operation) -> Option<String> {
    op.paginated
        .as_ref()
        .map(|_| format!("{}Pages", method_name(op)))
}
fn ty(service: &Service, id: &ShapeId, package: &str) -> String {
    match service.shape(id).expect("lowered target") {
        Shape::Unit { .. } => "kotlin.Unit".into(),
        Shape::Simple(s) => match s.kind {
            SimpleKind::String => "kotlin.String",
            SimpleKind::Boolean => "kotlin.Boolean",
            SimpleKind::Byte => "kotlin.Byte",
            SimpleKind::Short => "kotlin.Short",
            SimpleKind::Integer => "kotlin.Int",
            SimpleKind::Long => "kotlin.Long",
            SimpleKind::Float => "kotlin.Float",
            SimpleKind::Double => "kotlin.Double",
            SimpleKind::Timestamp => "kotlin.time.Instant",
            SimpleKind::Document => "kotlinx.serialization.json.JsonElement",
            SimpleKind::Blob => "kotlin.ByteArray",
            SimpleKind::BigInteger => "com.ionspin.kotlin.bignum.integer.BigInteger",
            SimpleKind::BigDecimal => "com.ionspin.kotlin.bignum.decimal.BigDecimal",
        }
        .into(),
        _ => format!("{package}.model.`{}`", service.name_of(id)),
    }
}

const PAGES_NOTE: &str = "Lazily fetches each page, following the continuation token until the service stops returning one; collecting the flow drives the requests.";

pub fn capabilities() -> crucible_ir::Capabilities {
    use crucible_ir::Feature;
    crucible_ir::Capabilities::new([
        Feature::Sparse,
        Feature::GreedyLabels,
        Feature::IntEnum,
        Feature::BigInteger,
        Feature::BigDecimal,
        Feature::NonBlobPayload,
        Feature::Clearable,
        Feature::ErrorPayload,
        Feature::MediaTypeHeaders,
        Feature::ErrorDocumentation,
        Feature::ServerStreaming,
        Feature::VersionHeader,
        Feature::UnversionedRequired,
    ])
}

pub fn emit(service: &Service, options: &Options) -> Result<Vec<File>, Diagnostics> {
    let exception = crucible_codegen_common::service_exception_name(service);
    service.require_capabilities(&capabilities())?;
    crucible_codegen_common::check_service_exception_name(service)?;
    let mut diagnostics = Diagnostics::default();
    if !service
        .protocol_settings
        .http
        .iter()
        .any(|version| version == "http/1.1")
    {
        diagnostics.push(
            &service.id,
            "Kotlin default multiplatform transports require an HTTP/1.1-compatible service",
        );
    }
    let client_name = client_name(service);
    if !options
        .package_name
        .split('.')
        .all(|s| identifier(s) && !keyword(s))
    {
        diagnostics.push(
            &service.id,
            "Kotlin package must contain non-keyword identifiers separated by dots",
        );
    }
    for (name, value) in [
        ("groupId", &options.group_id),
        ("artifactId", &options.artifact_id),
        ("version", &options.package_version),
    ] {
        if value.is_empty()
            || !value
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
        {
            diagnostics.push(&service.id, format!("invalid Maven {name}"));
        }
    }
    let mut names = BTreeSet::from_iter(
        [
            "Unit",
            "Builder",
            "kotlin",
            "java",
            "com",
            "kotlinx",
            "io",
            options.package_name.split('.').next().unwrap_or(""),
        ]
        .map(str::to_string),
    );
    for (id, shape) in &service.shapes {
        if id.is_prelude() || matches!(shape, Shape::Simple(_) | Shape::Unit { .. }) {
            continue;
        }
        let name = service.name_of(id);
        if !identifier(name) || !names.insert(name.into()) {
            diagnostics.push(id, "invalid or colliding Kotlin model name");
        }
        if let Shape::Structure(s) | Shape::Union(s) = shape {
            let mut members = BTreeSet::new();
            let mut accessors = BTreeSet::from_iter(
                [
                    "getClass",
                    "getMessage",
                    "getCause",
                    "getStackTrace",
                    "getSuppressed",
                    "getLocalizedMessage",
                    "getErrorName",
                    "getStatus",
                    "getRequestId",
                    "getHeaders",
                    "getRetryable",
                    "getThrottling",
                ]
                .map(str::to_string),
            );
            let mut variants = BTreeSet::from([
                "UnknownVariant".to_string(),
                "Models".to_string(),
                name.to_string(),
            ]);
            if matches!(shape, Shape::Union(_)) && name == "UnknownVariant" {
                diagnostics.push(id, "Kotlin union name collides with its unknown variant");
            }
            for m in &s.members {
                if !m.optional_on_client()
                    && m.default.as_ref().is_some_and(|value| {
                        models::default_expr(service, &m.target, value, &options.package_name)
                            .is_none()
                    })
                {
                    diagnostics.push(
                        &id.with_member(&m.name),
                        "unsupported Kotlin builder default",
                    );
                }
                let member = field(&m.name);
                if s.error.is_some() && service.error_docs_base.is_some() && member == "docUrl" {
                    diagnostics.push(
                        &id.with_member(&m.name),
                        "Kotlin error member collides with generated documentation property docUrl",
                    );
                }
                if member.starts_with("__crucibleField") {
                    diagnostics.push(
                        &id.with_member(&m.name),
                        "Kotlin member collides with internal presence storage",
                    );
                }
                if !members.insert(member.clone()) {
                    diagnostics.push(&id.with_member(&m.name), "Kotlin member name collision");
                }
                if matches!(shape, Shape::Structure(_)) {
                    let is_property = member.starts_with("is")
                        && member
                            .as_bytes()
                            .get(2)
                            .is_some_and(|c| !c.is_ascii_lowercase());
                    let suffix = if is_property {
                        member[2..].to_string()
                    } else {
                        models::variant(&member)
                    };
                    let getter = if is_property {
                        member
                    } else {
                        format!("get{suffix}")
                    };
                    let setter = format!("set{suffix}");
                    if !accessors.insert(getter) || !accessors.insert(setter) {
                        diagnostics.push(
                            &id.with_member(&m.name),
                            "Kotlin JVM accessor name collision",
                        );
                    }
                }
                if matches!(shape, Shape::Union(_)) && !variants.insert(models::variant(&m.name)) {
                    diagnostics.push(
                        &id.with_member(&m.name),
                        "Kotlin union variant name collision",
                    );
                }
            }
        }
        let enum_names: Vec<&str> = match shape {
            Shape::Enum(e) => e.values.iter().map(|v| v.name.as_str()).collect(),
            Shape::IntEnum(e) => e.values.iter().map(|v| v.name.as_str()).collect(),
            _ => Vec::new(),
        };
        if !enum_names.is_empty() {
            let mut values = BTreeSet::from(["Companion".to_string()]);
            for name in enum_names {
                if !values.insert(name.to_uppercase()) {
                    diagnostics.push(id, "Kotlin enum constant name collision");
                }
            }
        }
    }
    let mut methods = BTreeSet::from_iter(
        [
            "wait",
            "notify",
            "notifyAll",
            "getClass",
            "equals",
            "hashCode",
            "toString",
            "close",
            "retryQuota",
            "getRetryQuota",
        ]
        .map(str::to_string),
    );
    for op in &service.operations {
        if matches!(op.method.as_str(), "GET" | "HEAD")
            && (!op.request.body.is_empty() || op.request.payload.is_some())
        {
            diagnostics.push(
                &op.id,
                "Kotlin portable transports cannot send a GET or HEAD body",
            );
        }
        for method in [method_name(op)].into_iter().chain(pages_method_name(op)) {
            if !methods.insert(method) {
                diagnostics.push(&op.id, "Kotlin client method name collision");
            }
        }
    }
    permissions::check(service, &mut diagnostics);
    roles::check(service, &mut diagnostics);
    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }
    let package = &options.package_name;
    let header = format!(
        "// Generated by Crucible. DO NOT EDIT.\n@file:Suppress(\"DEPRECATION\")\npackage {package}\n\n"
    );
    let source = format!("src/commonMain/kotlin/{}", package.replace('.', "/"));
    let resource = format!("src/commonMain/resources/{}", package.replace('.', "/"));
    let schema = serde_json::to_string(&crucible_codegen_common::schema(service, field))
        .expect("schema serializes");
    let links = &Links { service, package };
    let (models, codecs) = models::emit(links);
    let service_summary = service
        .docs
        .clone()
        .or_else(|| service.title.clone())
        .unwrap_or_else(|| format!("Client for the {} service.", code(service.id.name())));
    let mut client = format!(
        "{}class {client_name}(config: ClientConfig) : AutoCloseable {{\n    private val runtime = ClientRuntime(config, {})\n{}    override fun close() = runtime.close()\n    /** This client's retry quota, shared by all of its calls: null in `RetryMode.LEGACY`. */\n    val retryQuota: RetryQuota? get() = runtime.retryQuota\n",
        kdoc_linked(links, "", Some(&service_summary), &[
            format!("Create one with `{client_name}(config)`, share it freely and call `close()` when finished: the client is safe to use from many coroutines at once, and `close()` releases the default HTTP engine and background work. A caller-supplied Ktor `HttpClient` stays owned by the caller and is not closed."),
            "Every operation is a `suspend` function. Failures surface as modeled errors, the service exception for any other error response, or a `NetworkError` when no response arrived.".to_string(),
        ], &["@param config endpoint, credentials, retry and timeout settings; copied on construction".to_string()], &DocNotes::default(), ""),
        literal(options.endpoint.as_deref().unwrap_or("")),
        kdoc("    ", None, &["Releases the client's own HTTP engine and timers; calls started afterwards fail.".to_string()], &[])
    );
    for op in &service.operations {
        let name = method_name(op);
        let input = op.input.as_ref().map(|id| ty(service, id, package));
        let output = op
            .output
            .as_ref()
            .map_or("kotlin.Unit".into(), |id| ty(service, id, package));
        let parameter = input
            .as_ref()
            .map_or(String::new(), |t| format!("input: {t}"));
        let argument = if input.is_some() { "input" } else { "null" };
        let in_doc: &[(&str, &str)] = if input.is_some() {
            &[("input", "the request")]
        } else {
            &[]
        };
        let (output_type, note, result_doc, invoke) = if op.response_mode
            == crucible_ir::ir::ResponseMode::ServerStream
        {
            (
                format!("{package}.ResponseStream<{output}>"),
                "Opens the response and suspends until its headers arrive. Close the stream even if it is never collected.",
                "the owned response stream",
                format!("runtime.openStream({}, {argument})", literal(op.name())),
            )
        } else {
            (
                output.clone(),
                "Suspends until the response has been decoded.",
                "the response",
                format!(
                    "runtime.call({}, {argument}) as {output}",
                    literal(op.name())
                ),
            )
        };
        client.push_str(&operation_kdoc(links, op, note, in_doc, result_doc, true));
        client.push_str(&format!(
            "    suspend fun `{name}`({parameter}): {output_type} = {invoke}\n"
        ));
        if let Some(input) = &input {
            client.push_str(&operation_kdoc(links, op, "Builds the request with a lambda; omit it to send an empty request when every member is optional.", &[("block", "fills the request builder")], result_doc, true));
            client.push_str(&format!("    suspend fun `{name}`(block: {input}.Builder.() -> kotlin.Unit = {{}}): {output_type} = `{name}`({input}(block))\n"));
        }

        if let Some(pages) = pages_method_name(op) {
            if let Some(input) = &input {
                client.push_str(&operation_kdoc(
                    links,
                    op,
                    PAGES_NOTE,
                    &[("block", "fills the request builder")],
                    "a cold flow of pages",
                    true,
                ));
                client.push_str(&format!("    fun `{pages}`(block: {input}.Builder.() -> kotlin.Unit = {{}}): kotlinx.coroutines.flow.Flow<{output}> = `{pages}`({input}(block))\n"));
            }
            client.push_str(&operation_kdoc(
                links,
                op,
                PAGES_NOTE,
                in_doc,
                "a cold flow of pages",
                true,
            ));
            client.push_str(&format!("    fun `{pages}`({parameter}): kotlinx.coroutines.flow.Flow<{output}> = kotlinx.coroutines.flow.flow {{\n        runtime.pages({}, {argument}).collect {{ emit(it as {output}) }}\n    }}\n",literal(op.name())));
        }
    }
    client.push_str("}\n");
    let provenance=serde_json::to_string_pretty(&serde_json::json!({"generatorVersion":env!("CARGO_PKG_VERSION"),"service":service.id.to_string(),"serviceVersion":service.version,"schemaSha256":format!("{:x}",Sha256::digest(schema.as_bytes()))})).expect("serializes");
    let mut files = vec![
        File {
            path: format!("{source}/ModelCodecs.kt"),
            contents: format!("{header}{codecs}"),
        },
        File {
            path: format!("{source}/{client_name}.kt"),
            contents: format!("{header}{client}"),
        },
        File {
            path: format!("{resource}/schema.json"),
            contents: schema.clone(),
        },
        File {
            path: format!("{resource}/crucible.json"),
            contents: provenance,
        },
    ];
    files.push(File { path: format!("{source}/WireSchema.kt"), contents: format!("{header}internal fun loadSchema(): kotlinx.serialization.json.JsonObject = kotlinx.serialization.json.Json.parseToJsonElement(listOf({}).joinToString(\"\")) as kotlinx.serialization.json.JsonObject\n", schema.chars().collect::<Vec<_>>().chunks(6000).map(|chunk| literal(&chunk.iter().collect::<String>())).collect::<Vec<_>>().join(",\n")) });
    files.extend(permissions::files(service, package, &source));
    files.extend(roles::files(service, package, &source));
    {
        use crucible_codegen_common::guide;
        let surface = surface::surface(service, options);
        let facts = snippet::guide(service, options);
        files.push(File {
            path: guide::README.into(),
            contents: guide::readme(service, &surface, &facts),
        });
        files.push(File {
            path: guide::AGENTS.into(),
            contents: guide::agents(service, &surface, &facts),
        });
    }
    for (name, body) in models {
        files.push(File {
            path: format!("{source}/model/{name}.kt"),
            contents: format!(
                "// Generated by Crucible. DO NOT EDIT.\n@file:Suppress(\"DEPRECATION\")\npackage {package}.model\n\n{body}"
            ),
        });
    }
    for (name, body) in [
        ("ClientConfig", include_str!("../runtime/ClientConfig.kt")),
        ("Auth", include_str!("../runtime/Auth.kt")),
        ("OptionalValue", include_str!("../runtime/OptionalValue.kt")),
        ("ModelFormat", include_str!("../runtime/ModelFormat.kt")),
        ("ClientRuntime", include_str!("../runtime/ClientRuntime.kt")),
        (
            "ResponseStream",
            include_str!("../runtime/ResponseStream.kt"),
        ),
        (
            "StreamProtocolError",
            include_str!("../runtime/StreamProtocolError.kt"),
        ),
        (
            "StreamCompression",
            include_str!("../runtime/StreamCompression.kt"),
        ),
        ("JsonCodec", include_str!("../runtime/JsonCodec.kt")),
        ("Endpoints", include_str!("../runtime/Endpoints.kt")),
        ("WireNumbers", include_str!("../runtime/WireNumbers.kt")),
        ("ServiceError", include_str!("../runtime/ServiceError.kt")),
        (
            exception.as_str(),
            include_str!("../runtime/ServiceException.kt"),
        ),
        ("RetryMode", include_str!("../runtime/RetryMode.kt")),
        ("RuntimeClock", include_str!("../runtime/RuntimeClock.kt")),
        ("RetryQuota", include_str!("../runtime/RetryQuota.kt")),
        (
            "CubicCalculator",
            include_str!("../runtime/CubicCalculator.kt"),
        ),
        (
            "AdaptiveRateLimiter",
            include_str!("../runtime/AdaptiveRateLimiter.kt"),
        ),
        ("RetryStrategy", include_str!("../runtime/RetryStrategy.kt")),
        ("TelemetryHook", include_str!("../runtime/TelemetryHook.kt")),
        ("CallTrace", include_str!("../runtime/CallTrace.kt")),
    ] {
        files.push(File {
            path: format!("{source}/{name}.kt"),
            contents: format!("{header}{}", runtime(service, body)),
        });
    }
    files.push(File {
        path: "pom.xml".into(),
        contents: include_str!("../runtime/pom.xml")
            .replace("\r\n", "\n")
            .replace("@GROUP@", &options.group_id)
            .replace("@ARTIFACT@", &options.artifact_id)
            .replace("@VERSION@", &options.package_version),
    });
    for (path, template) in [
        (
            "build.gradle.kts",
            include_str!("../runtime/build.gradle.kts"),
        ),
        (
            "settings.gradle.kts",
            include_str!("../runtime/settings.gradle.kts"),
        ),
    ] {
        files.push(File {
            path: path.into(),
            contents: template
                .replace("\r\n", "\n")
                .replace("@GROUP@", &options.group_id)
                .replace("@ARTIFACT@", &options.artifact_id)
                .replace("@VERSION@", &options.package_version)
                .replace("@PACKAGE@", &options.package_name),
        });
    }
    Ok(files)
}

fn runtime(service: &Service, source: &str) -> String {
    let source = crucible_codegen_common::service_exception_runtime(service, source);
    let mut include = true;
    let mut result = String::new();
    for line in source.lines() {
        match line.trim() {
            "// BEGIN ERROR DOCUMENTATION" => include = service.error_docs_base.is_some(),
            "// END ERROR DOCUMENTATION" => include = true,
            _ if include => {
                result.push_str(line);
                result.push('\n');
            }
            _ => {}
        }
    }
    if service.error_docs_base.is_none() {
        result = result.replace(
            "            val decoded = codec.decode(target, JsonObject(body)) as ServiceError\n            decoded\n",
            "            codec.decode(target, JsonObject(body)) as ServiceError\n",
        );
    }
    result
}
