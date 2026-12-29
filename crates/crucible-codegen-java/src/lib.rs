//! Java 17 models and synchronous/asynchronous HTTP clients packaged for Gradle and Maven.
mod docs;
mod permissions;
mod roles;
mod snippet;
mod surface;

use crucible_ir::ir::{DocNotes, Operation, Service, Shape, SimpleKind};
use crucible_ir::{Diagnostics, ShapeId};
pub(crate) use docs::Links;
use docs::{code, javadoc, javadoc_for, javadoc_linked, operation_javadoc};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub use surface::{guide_document, surface};

/// The client class: the service name plus `Client`.
pub(crate) fn client_name(service: &Service) -> String {
    format!("{}Client", service.id.name())
}

/// The asynchronous form of an operation's method.
pub(crate) fn async_name(operation: &str) -> String {
    format!("{}Async", method(operation))
}

/// The method iterating a `@paginated` operation's pages.
pub(crate) fn pages_name(operation: &str) -> String {
    format!("{}Pages", method(operation))
}

/// The method publishing a `@paginated` operation's pages.
pub(crate) fn pages_async_name(operation: &str) -> String {
    format!("{}PagesAsync", method(operation))
}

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
pub(crate) fn literal(text: &str) -> String {
    crucible_codegen_common::quoted(text)
}
// Package metadata must not become Kotlin string interpolation.
fn kotlin_literal(text: &str) -> String {
    literal(text).replace('$', "\\$")
}
fn keyword(text: &str) -> bool {
    [
        "abstract",
        "assert",
        "boolean",
        "break",
        "byte",
        "case",
        "catch",
        "char",
        "class",
        "const",
        "continue",
        "default",
        "do",
        "double",
        "else",
        "enum",
        "extends",
        "final",
        "finally",
        "float",
        "for",
        "goto",
        "if",
        "implements",
        "import",
        "instanceof",
        "int",
        "interface",
        "long",
        "native",
        "new",
        "package",
        "private",
        "protected",
        "public",
        "return",
        "short",
        "static",
        "strictfp",
        "super",
        "switch",
        "synchronized",
        "this",
        "throw",
        "throws",
        "transient",
        "try",
        "void",
        "volatile",
        "while",
        "true",
        "false",
        "null",
        "_",
        "record",
        "var",
        "yield",
        "sealed",
        "permits",
    ]
    .contains(&text)
}
fn identifier(text: &str) -> bool {
    !keyword(text)
        && text.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}
pub(crate) fn field(text: &str) -> String {
    if keyword(text) {
        format!("{text}_")
    } else {
        text.into()
    }
}
/// Whether a member's field is an `OptionalValue`, unset until a caller
/// sets it, so an output may lack it.
pub(crate) fn unset_field(member: &crucible_ir::ir::Member, union: bool) -> bool {
    member.optional_on_client() || union
}

/// Whether a builder may leave a member unset: it is an `OptionalValue`,
/// or its field starts at the modeled default. Only a member without
/// either is "Required." when the request is sent.
pub(crate) fn omittable(member: &crucible_ir::ir::Member, union: bool) -> bool {
    unset_field(member, union) || member.default.is_some()
}

pub(crate) fn member_field(text: &str, package: &str) -> String {
    let name = field(text);
    if name == package.split('.').next().expect("validated package") {
        format!("{name}_")
    } else {
        name
    }
}

/// Zero-argument clear methods can overload a one-argument member setter.
fn clear_methods<'a>(
    s: &'a crucible_ir::ir::Structure,
    package: &str,
) -> BTreeMap<&'a str, String> {
    let mut used = BTreeSet::new();
    s.members
        .iter()
        .filter(|member| member.clearable)
        .map(|member| {
            let field = member_field(&member.name, package);
            let mut chars = field.chars();
            let base = format!(
                "clear{}{}",
                chars.next().expect("member").to_ascii_uppercase(),
                chars.as_str()
            );
            let mut method = base.clone();
            let mut suffix = 2;
            while !used.insert(method.clone()) {
                method = format!("{base}{suffix}");
                suffix += 1;
            }
            (member.name.as_str(), method)
        })
        .collect()
}
pub(crate) fn accessor(name: &str, error: bool) -> String {
    if error
        && [
            "errorName",
            "status",
            "requestId",
            "headers",
            "body",
            "retryable",
            "throttling",
        ]
        .contains(&name)
    {
        format!("{name}Value")
    } else {
        name.to_string()
    }
}
pub(crate) fn method(text: &str) -> String {
    let mut chars = text.chars();
    field(&format!(
        "{}{}",
        chars.next().expect("name").to_ascii_lowercase(),
        chars.as_str()
    ))
}
pub(crate) fn ty(service: &Service, id: &ShapeId, package: &str) -> String {
    match service.shape(id).expect("lowered target") {
        Shape::Unit { .. } => format!("{package}.model.Unit"),
        Shape::Simple(s) => match s.kind {
            SimpleKind::String => "java.lang.String",
            SimpleKind::Boolean => "java.lang.Boolean",
            SimpleKind::Byte => "java.lang.Byte",
            SimpleKind::Short => "java.lang.Short",
            SimpleKind::Integer => "java.lang.Integer",
            SimpleKind::Long => "java.lang.Long",
            SimpleKind::Float => "java.lang.Float",
            SimpleKind::Double => "java.lang.Double",
            SimpleKind::Timestamp => "java.time.Instant",
            SimpleKind::Document => "com.google.gson.JsonElement",
            SimpleKind::Blob => "byte[]",
            SimpleKind::BigInteger => "java.math.BigInteger",
            SimpleKind::BigDecimal => "java.math.BigDecimal",
        }
        .into(),
        Shape::List(list) if !recursive_collection(service, id, id, &mut BTreeSet::new()) => {
            format!(
                "java.util.List<{}>",
                ty(service, &list.member.target, package)
            )
        }
        Shape::Map(map) if !recursive_collection(service, id, id, &mut BTreeSet::new()) => format!(
            "java.util.Map<{}, {}>",
            ty(service, &map.key.target, package),
            ty(service, &map.value.target, package)
        ),
        _ => format!("{package}.model.{}", service.name_of(id)),
    }
}
pub(crate) fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

// Defaults are already resolved by lowering. Initialize each model instance with
// its own mutable defaults; setters may still explicitly replace them with null.
fn default_expression(
    service: &Service,
    id: &ShapeId,
    value: &serde_json::Value,
    package: &str,
) -> Option<String> {
    let native = ty(service, id, package);
    Some(match service.shape(id)? {
        Shape::Simple(simple) => match simple.kind {
            SimpleKind::String => literal(value.as_str()?),
            SimpleKind::Boolean => value.as_bool()?.to_string(),
            SimpleKind::Byte
            | SimpleKind::Short
            | SimpleKind::Integer
            | SimpleKind::Long
            | SimpleKind::Float
            | SimpleKind::Double => {
                value.as_number()?;
                let exact = match simple.kind {
                    SimpleKind::Byte => Some("byteValueExact"),
                    SimpleKind::Short => Some("shortValueExact"),
                    SimpleKind::Integer => Some("intValueExact"),
                    SimpleKind::Long => Some("longValueExact"),
                    _ => None,
                };
                if value.as_i64().is_none()
                    && let Some(exact) = exact
                {
                    format!(
                        "new java.math.BigDecimal({}).{exact}()",
                        literal(&value.to_string())
                    )
                } else {
                    format!("{native}.valueOf({})", literal(&value.to_string()))
                }
            }
            SimpleKind::BigInteger | SimpleKind::BigDecimal => {
                format!("new {native}({})", literal(&value.to_string()))
            }
            SimpleKind::Document => format!(
                "com.google.gson.JsonParser.parseString({})",
                literal(&value.to_string())
            ),
            SimpleKind::Blob => format!(
                "java.util.Base64.getDecoder().decode({})",
                literal(value.as_str()?)
            ),
            SimpleKind::Timestamp => {
                if let Some(text) = value.as_str() {
                    format!("java.time.Instant.parse({})", literal(text))
                } else {
                    value.as_number()?;
                    let decimal =
                        format!("new java.math.BigDecimal({})", literal(&value.to_string()));
                    format!(
                        "java.time.Instant.ofEpochSecond({decimal}.longValue(), {decimal}.remainder(java.math.BigDecimal.ONE).movePointRight(9).longValueExact())"
                    )
                }
            }
        },
        Shape::Enum(_) => format!("new {native}({})", literal(value.as_str()?)),
        Shape::IntEnum(_) => format!("new {native}({})", value.as_i64()?),
        Shape::List(_) if value.as_array()?.is_empty() => {
            if recursive_collection(service, id, id, &mut BTreeSet::new()) {
                format!("new {native}()")
            } else {
                "new java.util.ArrayList<>()".into()
            }
        }
        Shape::Map(_) if value.as_object()?.is_empty() => {
            if recursive_collection(service, id, id, &mut BTreeSet::new()) {
                format!("new {native}()")
            } else {
                "new java.util.LinkedHashMap<>()".into()
            }
        }
        _ => return None,
    })
}

pub fn capabilities() -> crucible_ir::Capabilities {
    use crucible_ir::Feature;
    crucible_ir::Capabilities::new([
        Feature::GreedyLabels,
        Feature::Sparse,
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
    let client_name = client_name(service);
    let mut diagnostics = Diagnostics::default();
    if !options.package_name.split('.').all(identifier) {
        diagnostics.push(
            &service.id,
            "Java package must contain valid identifiers separated by dots",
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
    let mut types = BTreeSet::from(["Unit".to_string(), "Builder".to_string()]);
    types.extend([
        "java".to_string(),
        "com".to_string(),
        options
            .package_name
            .split('.')
            .next()
            .unwrap_or_default()
            .to_string(),
    ]);
    for (id, shape) in &service.shapes {
        if id.is_prelude() || matches!(shape, Shape::Simple(_) | Shape::Unit { .. }) {
            continue;
        }
        let name = service.name_of(id);
        if !identifier(name) || !types.insert(name.to_string()) {
            diagnostics.push(id, "invalid or colliding Java model name");
        }
        if let Shape::Structure(s) | Shape::Union(s) = shape {
            let mut members = BTreeSet::new();
            let mut accessors = BTreeSet::new();
            for m in &s.members {
                if !m.optional_on_client()
                    && let Some(value) = m.default.as_ref()
                    && default_expression(service, &m.target, value, &options.package_name)
                        .is_none()
                {
                    diagnostics.push(
                        &id.with_member(&m.name),
                        "unsupported Java native default value",
                    );
                }
                let native = member_field(&m.name, &options.package_name);
                if s.error.is_some() && service.error_docs_base.is_some() && native == "docUrl" {
                    diagnostics.push(
                        &id.with_member(&m.name),
                        "Java error member collides with generated documentation accessor docUrl",
                    );
                }
                if !accessors.insert(accessor(&native, s.error.is_some())) {
                    diagnostics.push(
                        &id.with_member(&m.name),
                        "Java model accessor name collision",
                    );
                }
                if [
                    "builder",
                    "wait",
                    "notify",
                    "notifyAll",
                    "getClass",
                    "hashCode",
                    "toString",
                    "clone",
                    "finalize",
                    "getMessage",
                    "getCause",
                    "getStackTrace",
                    "getSuppressed",
                    "getLocalizedMessage",
                    "fillInStackTrace",
                    "printStackTrace",
                ]
                .contains(&native.as_str())
                {
                    diagnostics.push(
                        &id.with_member(&m.name),
                        "Java model accessor name collision",
                    );
                }
                if !members.insert(native.clone())
                    || matches!(shape, Shape::Union(_)) && native == "unknownVariant"
                    || s.error.is_some() && native == "serialVersionUID"
                {
                    diagnostics.push(&id.with_member(&m.name), "Java member name collision");
                }
            }
        }
        let enum_names: Vec<_> = match shape {
            Shape::Enum(e) => e.values.iter().map(|v| &v.name).collect(),
            Shape::IntEnum(e) => e.values.iter().map(|v| &v.name).collect(),
            _ => Vec::new(),
        };
        {
            let mut values = BTreeSet::new();
            for name in enum_names {
                if !values.insert(field(name).to_uppercase()) {
                    diagnostics.push(id, "Java enum constant name collision");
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
            "hashCode",
            "equals",
            "toString",
        ]
        .map(str::to_string),
    );
    for op in &service.operations {
        let paginators = op
            .paginated
            .as_ref()
            .map(|_| [pages_name(op.name()), pages_async_name(op.name())]);
        for name in [method(op.name()), async_name(op.name())]
            .into_iter()
            .chain(paginators.into_iter().flatten())
        {
            if !methods.insert(name) {
                diagnostics.push(&op.id, "Java client method name collision");
            }
        }
    }
    permissions::check(service, &mut diagnostics);
    roles::check(service, &mut diagnostics);
    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }
    let package = &options.package_name;
    let links = &Links { service, package };
    let header = format!("// Generated by Crucible. DO NOT EDIT.\npackage {package};\n\n");
    let source = format!("src/main/java/{}", package.replace('.', "/"));
    let resource = format!("src/main/resources/{}", package.replace('.', "/"));
    let file = |path: String, contents: String| File { path, contents };
    let schema = serde_json::to_string(&crucible_codegen_common::schema(service, field))
        .expect("schema serializes");
    let mut model_files = vec![file(
        format!("{source}/model/Unit.java"),
        format!(
            "package {package}.model;\n/** The empty input or output of an operation that declares none. */\npublic record Unit() {{}}\n"
        ),
    )];
    let mut registry = String::from(
        "    static java.util.Map<java.lang.String, java.lang.Class<?>> classes() {\n        java.util.Map<java.lang.String, java.lang.Class<?>> result = new java.util.HashMap<>();\n",
    );
    for (id, shape) in &service.shapes {
        if id.is_prelude() || matches!(shape, Shape::Simple(_) | Shape::Unit { .. }) {
            continue;
        }
        let name = service.name_of(id);
        let native = ty(service, id, package);
        let class = match shape {
            Shape::List(_) if !recursive_collection(service, id, id, &mut BTreeSet::new()) => {
                "java.util.ArrayList".to_string()
            }
            Shape::Map(_) if !recursive_collection(service, id, id, &mut BTreeSet::new()) => {
                "java.util.LinkedHashMap".to_string()
            }
            _ => native.clone(),
        };
        registry.push_str(&format!(
            "        result.put({}, {class}.class);\n",
            literal(&id.to_string())
        ));
        if matches!(shape, Shape::List(_) | Shape::Map(_))
            && !recursive_collection(service, id, id, &mut BTreeSet::new())
        {
            continue;
        }
        let mut models =
            format!("// Generated by Crucible. DO NOT EDIT.\npackage {package}.model;\n\n");
        match shape {
            Shape::List(l) => {
                models.push_str(&javadoc_linked(
                    links,
                    "    ",
                    l.docs.as_deref(),
                    &[format!(
                        "A recursive list of {}; a nominal type breaks the cycle.",
                        code(&l.member.target.to_string())
                    )],
                    &[],
                    &l.notes,
                ));
                let hidden = if service.sensitive(&l.member) {
                    "        @Override public java.lang.String toString() { return ".to_string()
                        + &format!("{package}.ModelFormat.REDACTED; }}\n")
                } else {
                    String::new()
                };
                models.push_str(&format!("    public final class {name} extends java.util.ArrayList<{}> {{\n        private static final long serialVersionUID = 1L;\n        /** Creates an empty collection. */\n        public {name}() {{}}\n{hidden}    }}\n",ty(service,&l.member.target,package)))
            }
            Shape::Map(m) => {
                models.push_str(&javadoc_linked(
                    links,
                    "    ",
                    m.docs.as_deref(),
                    &["A recursive map; a nominal type breaks the cycle.".to_string()],
                    &[],
                    &m.notes,
                ));
                let hidden = if service.sensitive(&m.key) || service.sensitive(&m.value) {
                    "        @Override public java.lang.String toString() { return ".to_string()
                        + &format!("{package}.ModelFormat.REDACTED; }}\n")
                } else {
                    String::new()
                };
                models.push_str(&format!("    public final class {name} extends java.util.LinkedHashMap<{}, {}> {{\n        private static final long serialVersionUID = 1L;\n        /** Creates an empty collection. */\n        public {name}() {{}}\n{hidden}    }}\n",ty(service,&m.key.target,package),ty(service,&m.value.target,package)))
            }
            Shape::Enum(e) => {
                models.push_str(&javadoc_linked(links, "    ", e.docs.as_deref(), &["An open enum: values this client does not know are preserved, so compare with the constants or {@link #value()}.".to_string()], &["@param value the wire value".to_string()], &e.notes));
                models.push_str(&format!("    public record {name}(java.lang.String value) {{\n        /**\n         * Requires a non-null value.\n         *\n         * @param value the wire value\n         */\n        public {name} {{ java.util.Objects.requireNonNull(value); }}\n        /** @return the wire value. */\n        @Override public java.lang.String toString() {{ return value; }}\n"));
                for v in &e.values {
                    models.push_str(&javadoc_linked(
                        links,
                        "        ",
                        v.docs.as_deref(),
                        &[format!("The {} value.", code(&v.value))],
                        &[],
                        &v.notes,
                    ));
                    models.push_str(&format!(
                        "        public static final {name} {} = new {name}({});\n",
                        field(&v.name).to_uppercase(),
                        literal(&v.value)
                    ));
                }
                models.push_str("    }\n");
            }
            Shape::IntEnum(e) => {
                models.push_str(&javadoc_linked(links, "    ", e.docs.as_deref(), &["An open integer enum: values this client does not know are preserved, so compare with the constants or {@link #value()}.".to_string()], &["@param value the wire value".to_string()], &e.notes));
                models.push_str(&format!("    public record {name}(int value) {{\n        /** @return the wire value. */\n        @Override public java.lang.String toString() {{ return java.lang.Integer.toString(value); }}\n"));
                for v in &e.values {
                    models.push_str(&javadoc_linked(
                        links,
                        "        ",
                        v.docs.as_deref(),
                        &[format!("The {} value.", code(&v.value.to_string()))],
                        &[],
                        &v.notes,
                    ));
                    models.push_str(&format!(
                        "        public static final {name} {} = new {name}({});\n",
                        field(&v.name).to_uppercase(),
                        v.value
                    ));
                }
                models.push_str("    }\n");
            }
            Shape::Structure(s) | Shape::Union(s) => {
                let is_union = matches!(shape, Shape::Union(_));
                let mut notes = vec![];
                if let Some(error) = &s.error {
                    notes.push(format!("A modeled error: HTTP {}, a {} fault. It is thrown by operations that list it and extends {{@link {package}.{exception}}}.", error.status, if matches!(error.fault, crucible_ir::ir::Fault::Client) { "client" } else { "server" }));
                } else if is_union {
                    notes.push("A union: exactly one variant is set. A variant this client does not know is kept in {@code unknownVariant}.".to_string());
                } else {
                    notes.push(format!("Build one with {{@link #builder()}}; the public fields are also writable. Model shape {}.", code(&id.to_string())));
                }
                models.push_str(&javadoc_linked(
                    links,
                    "    ",
                    s.docs.as_deref(),
                    &notes,
                    &[],
                    &s.notes,
                ));
                models.push_str(&format!(
                    "    public final class {name}{} {{\n",
                    if s.error.is_some() {
                        format!(" extends {package}.{exception}")
                    } else {
                        String::new()
                    }
                ));
                if s.error.is_some() {
                    models.push_str("        private static final long serialVersionUID = 1L;\n");
                }
                models.push_str(&javadoc(
                    "        ",
                    None,
                    &["Creates an instance with every member unset or defaulted.".to_string()],
                    &[],
                ));
                models.push_str(&format!("        public {name}() {{}}\n"));
                for m in &s.members {
                    let t = ty(service, &m.target, package);
                    let f = member_field(&m.name, package);
                    let optional = unset_field(m, is_union);
                    let note = if optional {
                        format!(
                            "Unset members are omitted from requests; see {{@link {package}.OptionalValue}}."
                        )
                    } else if m.default.is_some() {
                        "Has a default value.".to_string()
                    } else {
                        "Required.".to_string()
                    };
                    models.push_str(&javadoc_linked(
                        links,
                        "        ",
                        m.docs
                            .as_deref()
                            .or(Some(&format!("The `{}` member.", m.name))),
                        &[note],
                        &[],
                        &m.notes,
                    ));
                    if optional {
                        models.push_str(&format!("        public {package}.OptionalValue<{t}> {f} = {package}.OptionalValue.unset();\n"));
                    } else {
                        let initial = m
                            .default
                            .as_ref()
                            .map(|value| {
                                format!(
                                    " = {}",
                                    default_expression(service, &m.target, value, package)
                                        .expect("validated default")
                                )
                            })
                            .unwrap_or_default();
                        models.push_str(&format!("        public {t} {f}{initial};\n"));
                    }
                }
                if is_union {
                    models.push_str(&javadoc(
                        "        ",
                        None,
                        &[
                            "The variant this client does not recognize, or {@code null}."
                                .to_string(),
                        ],
                        &[],
                    ));
                    models.push_str(&format!(
                        "        public {package}.UnknownUnion unknownVariant;\n"
                    ));
                }
                models.push_str(&javadoc(
                    "        ",
                    None,
                    &[],
                    &[format!("@return a new builder for {}", code(name))],
                ));
                models.push_str(
                    "        public static Builder builder() { return new Builder(); }\n",
                );
                let mut builder = javadoc(
                    "        ",
                    None,
                    &[format!(
                        "Builds {}; each setter returns the builder.",
                        code(name)
                    )],
                    &[],
                );
                builder.push_str(&format!("        public static final class Builder {{\n            private final {name} value = new {name}();\n"));
                builder.push_str(&javadoc(
                    "            ",
                    None,
                    &["Creates an empty builder.".to_string()],
                    &[],
                ));
                builder.push_str("            public Builder() {}\n");
                let clear_methods = clear_methods(s, package);
                for (index, m) in s.members.iter().enumerate() {
                    let t = ty(service, &m.target, package);
                    let f = member_field(&m.name, package);
                    let optional = unset_field(m, is_union);
                    // '$' cannot occur in a lowered member name, keeping
                    // these private flags independent of modeled identifiers.
                    let set_default = if !optional && m.default.is_some() {
                        builder.push_str(&format!(
                            "            private boolean $defaultSet{index};\n"
                        ));
                        format!("$defaultSet{index} = true; ")
                    } else {
                        String::new()
                    };
                    let read = if optional {
                        format!("{f}.value()")
                    } else {
                        f.clone()
                    };
                    let getter = accessor(&f, s.error.is_some());
                    models.push_str(&javadoc(
                        "        ",
                        None,
                        &[],
                        &[format!(
                            "@return the {} member{}",
                            code(&m.name),
                            if optional { ", or null when unset" } else { "" }
                        )],
                    ));
                    models.push_str(&format!(
                        "        public {t} {getter}() {{ return {read}; }}\n"
                    ));
                    let assigned = if optional {
                        format!("{package}.OptionalValue.of(item)")
                    } else {
                        "item".into()
                    };
                    let clear = if is_union {
                        s.members
                            .iter()
                            .map(|other| {
                                format!(
                                    "value.{} = {package}.OptionalValue.unset(); ",
                                    member_field(&other.name, package)
                                )
                            })
                            .collect::<String>()
                            + "value.unknownVariant = null; "
                    } else {
                        String::new()
                    };
                    builder.push_str(&javadoc(
                        "            ",
                        None,
                        &[format!(
                            "Sets the {} member{}.",
                            code(&m.name),
                            if is_union {
                                ", clearing any other variant"
                            } else {
                                ""
                            }
                        )],
                        &[
                            "@param item the new value".to_string(),
                            "@return this builder".to_string(),
                        ],
                    ));
                    builder.push_str(&format!("            public Builder {f}({t} item) {{ {clear}{set_default}value.{f} = {assigned}; return this; }}\n"));
                    if let Some(method) = clear_methods.get(m.name.as_str()) {
                        builder.push_str(&javadoc(
                            "            ",
                            None,
                            &[format!("Sends explicit null for {}.", code(&m.name))],
                            &["@return this builder".to_string()],
                        ));
                        builder.push_str(&format!("            public Builder {method}() {{ value.{f} = {package}.OptionalValue.of(null); return this; }}\n"));
                    }
                }
                builder.push_str(&javadoc(
                    "            ",
                    None,
                    &[],
                    &[format!("@return a new {}", code(name))],
                ));
                builder.push_str(&format!("            public {name} build() {{\n                {name} result = new {name}();\n"));
                for (index, m) in s.members.iter().enumerate() {
                    let f = member_field(&m.name, package);
                    let assigned = if !m.optional_on_client() && m.default.is_some() && !is_union {
                        format!("if ($defaultSet{index}) ")
                    } else {
                        String::new()
                    };
                    builder.push_str(&format!(
                        "                {assigned}result.{f} = value.{f};\n"
                    ));
                }
                if is_union {
                    builder.push_str(
                        "                result.unknownVariant = value.unknownVariant;\n",
                    );
                }
                builder.push_str("                return result;\n            }\n");
                if is_union {
                    let clear = s
                        .members
                        .iter()
                        .map(|other| {
                            format!(
                                "value.{} = {package}.OptionalValue.unset(); ",
                                member_field(&other.name, package)
                            )
                        })
                        .collect::<String>();
                    builder.push_str(&javadoc(
                        "            ",
                        None,
                        &["Sets the unrecognized variant, clearing every other one.".to_string()],
                        &[
                            "@param item the unknown variant".to_string(),
                            "@return this builder".to_string(),
                        ],
                    ));
                    builder.push_str(&format!("            public Builder unknownVariant({package}.UnknownUnion item) {{ {clear}value.unknownVariant = item; return this; }}\n"));
                }
                builder.push_str("        }\n");
                models.push_str(&builder);
                // Sensitive members never reach the string; see `ModelFormat`.
                let mut pairs = String::new();
                if s.error.is_some() && !s.members.iter().any(|m| m.name == "message") {
                    pairs.push_str(", \"message\", getMessage()");
                }
                for m in &s.members {
                    let f = member_field(&m.name, package);
                    let value =
                        if shape.sensitive() || crucible_codegen_common::redacted(service, m) {
                            format!("{package}.ModelFormat.redact({f})")
                        } else {
                            f
                        };
                    pairs.push_str(&format!(", {}, {value}", literal(&m.name)));
                }
                if is_union {
                    pairs.push_str(&format!(
                        ", \"unknownVariant\", {package}.ModelFormat.present(unknownVariant)"
                    ));
                }
                models.push_str(&javadoc(
                    "        ",
                    None,
                    &[],
                    &[format!(
                        "@return {} with every set member; sensitive members are redacted",
                        code(&format!("{name}(member=value, ...)"))
                    )],
                ));
                models.push_str(&format!("        @Override public java.lang.String toString() {{ return {package}.ModelFormat.format({}{pairs}); }}\n", literal(name)));
                models.push_str("    }\n");
            }
            _ => unreachable!(),
        }
        model_files.push(file(format!("{source}/model/{name}.java"), models));
    }
    registry.push_str("        return java.util.Map.copyOf(result);\n    }\n");
    let registry = format!("{header}final class ModelRegistry {{\n{registry}}}\n");
    let service_summary = service
        .docs
        .clone()
        .or_else(|| service.title.clone())
        .unwrap_or_else(|| format!("Client for the `{}` service.", service.id.name()));
    let mut client = format!("{header}{}", javadoc_linked(links, "", Some(&service_summary), &[
        format!("Create one with {{@code new {client_name}(config)}} and share it: the client is thread-safe and holds no per-call state, so a single instance can serve every thread."),
        "The configuration is copied on construction. Every operation has a blocking form and an {@code Async} form returning a {@link java.util.concurrent.CompletableFuture}; the client opens no resources of its own, so there is nothing to close. A caller-supplied {@link java.net.http.HttpClient} stays owned by the caller.".to_string(),
        "Failures surface as modeled errors, the service exception for any other error response, or a network error when no response arrived.".to_string(),
    ], &[], &DocNotes::default()));
    client.push_str(&format!(
        "public final class {client_name} {{\n    private final ClientRuntime runtime;\n{}    public {client_name}(ClientConfig config) {{\n        runtime = new ClientRuntime(config, {}, ModelRegistry.classes());\n    }}\n",
        javadoc("    ", None, &["Creates a client from a copy of the configuration.".to_string()], &["@param config endpoint, token, retry and timeout settings".to_string(), "@throws IllegalArgumentException if the endpoint or a retry setting is invalid".to_string()]),
        literal(options.endpoint.as_deref().unwrap_or(""))
    ));
    for op in &service.operations {
        let name = method(op.name());
        let async_name = async_name(op.name());
        let pages_method = pages_name(op.name());
        let pages_async = pages_async_name(op.name());
        let input = op.input.as_ref().map(|id| ty(service, id, package));
        let output = op
            .output
            .as_ref()
            .map_or(format!("{package}.model.Unit"), |id| {
                ty(service, id, package)
            });
        let parameter = input
            .as_ref()
            .map_or(String::new(), |t| format!("{t} input"));
        let argument = if input.is_some() { "input" } else { "null" };
        let in_doc: &[(&str, &str)] = if input.is_some() {
            &[("input", "the request")]
        } else {
            &[]
        };
        let cfg_doc: &[(&str, &str)] = if input.is_some() {
            &[("configure", "fills the request builder")]
        } else {
            &[]
        };
        let streaming = op.response_mode == crucible_ir::ir::ResponseMode::ServerStream;
        let (output_type, runtime_method, async_note, result_doc, blocking_note) = if streaming {
            (
                format!("{package}.ResponseStream<{output}>"),
                "openStream",
                if input.is_some() {
                    "Opens the response asynchronously. Keep the input unchanged until the future completes. Close the returned stream even when it is never consumed."
                } else {
                    "Opens the response asynchronously. Close the returned stream even when it is never consumed."
                },
                "the owned response stream",
                "Opens the response. Read items on demand and close the stream with try-with-resources.",
            )
        } else {
            (
                output.clone(),
                "call",
                "Asynchronous form: the future completes exceptionally with the errors of the blocking form.",
                "the response",
                "Blocking form: returns when the response has been decoded.",
            )
        };
        let future_doc = format!("a future of {result_doc}");
        let od = |variant: &str, params: &[(&str, &str)], returns: &str, throws: bool| {
            operation_javadoc(links, op, variant, params, returns, throws)
        };
        client.push_str(&od(async_note, in_doc, &future_doc, false));
        client.push_str(&format!("    public java.util.concurrent.CompletableFuture<{output_type}> {async_name}({parameter}) {{\n        return runtime.{runtime_method}({}, {argument}, {output}.class);\n    }}\n",literal(op.name())));
        client.push_str(&od(blocking_note, in_doc, result_doc, true));
        let await_method = if streaming { "awaitStream" } else { "await" };
        client.push_str(&format!("    public {output_type} {name}({parameter}) {{\n        return ClientRuntime.{await_method}({async_name}({}));\n    }}\n",if input.is_some(){"input"}else{""}));
        if let Some(input) = &input {
            if op.input.as_ref().is_some_and(|id| matches!(service.shape(id), Some(Shape::Structure(s)) if s.members.iter().all(|m| m.optional_on_client()))) {
                client.push_str(&od("Calls the operation with an empty request, since every input member is optional.", &[], result_doc, true));
                client.push_str(&format!("    public {output_type} {name}() {{ return {name}({input}.builder().build()); }}\n"));
                client.push_str(&od(async_note, &[], &future_doc, false));
                client.push_str(&format!("    public java.util.concurrent.CompletableFuture<{output_type}> {async_name}() {{ return {async_name}({input}.builder().build()); }}\n"));
            }
            client.push_str(&od(
                "Builds the request with a lambda: {@code client.call(b -> b.member(value))}.",
                cfg_doc,
                result_doc,
                true,
            ));
            client.push_str(&format!("    public {output_type} {name}(java.util.function.Consumer<{input}.Builder> configure) {{\n        var builder = {input}.builder(); configure.accept(builder); return {name}(builder.build());\n    }}\n"));
            client.push_str(&od(async_note, cfg_doc, &future_doc, false));
            client.push_str(&format!("    public java.util.concurrent.CompletableFuture<{output_type}> {async_name}(java.util.function.Consumer<{input}.Builder> configure) {{\n        var builder = {input}.builder(); configure.accept(builder); return {async_name}(builder.build());\n    }}\n"));
        }
        if op.paginated.is_some() {
            let pages = "Lazily fetches each page, following the continuation token until the service stops returning one. A page is requested only when the previous one has been consumed.";
            if let Some(input) = &input {
                client.push_str(&od(pages, cfg_doc, "an iterator over the pages", true));
                client.push_str(&format!("    public java.util.Iterator<{output}> {pages_method}(java.util.function.Consumer<{input}.Builder> configure) {{\n        var builder = {input}.builder(); configure.accept(builder); return {pages_method}(builder.build());\n    }}\n"));
            }
            client.push_str(&od(pages, in_doc, "an iterator over the pages", true));
            client.push_str(&format!("    public java.util.Iterator<{output}> {pages_method}({parameter}) {{\n        return runtime.pages({}, {argument}, {output}.class);\n    }}\n",literal(op.name())));
            let apages = "Reactive form of the pages: each page is delivered as the subscriber requests it, and an error ends the stream.";
            client.push_str(&od(apages, in_doc, "a publisher of the pages", false));
            client.push_str(&format!("    public java.util.concurrent.Flow.Publisher<{output}> {pages_async}({parameter}) {{\n        return runtime.pagesAsync({}, {argument}, {output}.class);\n    }}\n",literal(op.name())));
            if let Some(input) = &input {
                client.push_str(&od(apages, cfg_doc, "a publisher of the pages", false));
                client.push_str(&format!("    public java.util.concurrent.Flow.Publisher<{output}> {pages_async}(java.util.function.Consumer<{input}.Builder> configure) {{\n        var builder = {input}.builder(); configure.accept(builder); return {pages_async}(builder.build());\n    }}\n"));
                if op.input.as_ref().is_some_and(|id| matches!(service.shape(id), Some(Shape::Structure(s)) if s.members.iter().all(|m| m.optional_on_client()))) {
                    client.push_str(&od(apages, &[], "a publisher of the pages", false));
                    client.push_str(&format!("    public java.util.concurrent.Flow.Publisher<{output}> {pages_async}() {{ return {pages_async}({input}.builder().build()); }}\n"));
                }
            }
        }
    }
    client.push_str("}\n");
    let pom = format!(
        "<project xmlns=\"http://maven.apache.org/POM/4.0.0\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:schemaLocation=\"http://maven.apache.org/POM/4.0.0 https://maven.apache.org/xsd/maven-4.0.0.xsd\">\n  <modelVersion>4.0.0</modelVersion>\n  <groupId>{}</groupId><artifactId>{}</artifactId><version>{}</version>\n  <properties><maven.compiler.release>17</maven.compiler.release><project.build.sourceEncoding>UTF-8</project.build.sourceEncoding></properties>\n  <dependencies><dependency><groupId>com.google.code.gson</groupId><artifactId>gson</artifactId><version>2.13.2</version></dependency></dependencies>\n  <build><plugins><plugin><groupId>org.apache.maven.plugins</groupId><artifactId>maven-compiler-plugin</artifactId><version>3.14.1</version></plugin></plugins></build>\n</project>\n",
        xml(&options.group_id),
        xml(&options.artifact_id),
        xml(&options.package_version)
    );
    let gradle = format!(
        "plugins {{\n    `java-library`\n    `maven-publish`\n}}\n\ngroup = {}\nversion = {}\n\nrepositories {{\n    mavenCentral()\n}}\n\ndependencies {{\n    api(\"com.google.code.gson:gson:2.13.2\")\n}}\n\njava {{\n    sourceCompatibility = JavaVersion.VERSION_17\n    targetCompatibility = JavaVersion.VERSION_17\n    withSourcesJar()\n}}\n\ntasks.withType<JavaCompile>().configureEach {{\n    options.release.set(17)\n    options.encoding = \"UTF-8\"\n}}\n\npublishing {{\n    publications {{\n        create<MavenPublication>(\"sdk\") {{\n            from(components[\"java\"])\n        }}\n    }}\n}}\n",
        kotlin_literal(&options.group_id),
        kotlin_literal(&options.package_version),
    );
    let settings = format!(
        "rootProject.name = {}\n",
        kotlin_literal(&options.artifact_id),
    );
    let provenance=serde_json::to_string_pretty(&serde_json::json!({"generatorVersion":env!("CARGO_PKG_VERSION"),"service":service.id.to_string(),"serviceVersion":service.version,"schemaSha256":format!("{:x}",Sha256::digest(schema.as_bytes()))})).expect("serializes");
    let mut files = vec![
        file("pom.xml".into(), pom),
        file("build.gradle.kts".into(), gradle),
        file("settings.gradle.kts".into(), settings),
        file(format!("{source}/ModelRegistry.java"), registry),
        file(format!("{source}/{client_name}.java"), client),
        file(format!("{resource}/schema.json"), schema),
        file(format!("{resource}/crucible.json"), provenance),
    ];
    files.extend(model_files);
    files.extend(permissions::files(service, package, &source));
    files.extend(roles::files(service, package, &source));
    {
        use crucible_codegen_common::guide;
        let surface = surface::surface(service, options);
        let facts = snippet::guide(service, options);
        files.push(file(
            guide::README.into(),
            guide::readme(service, &surface, &facts),
        ));
        files.push(file(
            guide::AGENTS.into(),
            guide::agents(service, &surface, &facts),
        ));
    }
    for (name, body) in [
        (
            "ClientRuntime",
            include_str!("../runtime/ClientRuntime.java"),
        ),
        ("ClientConfig", include_str!("../runtime/ClientConfig.java")),
        (
            "ResponseStream",
            include_str!("../runtime/ResponseStream.java"),
        ),
        (
            "StreamProtocolError",
            include_str!("../runtime/StreamProtocolError.java"),
        ),
        (
            "StreamCompression",
            include_str!("../runtime/StreamCompression.java"),
        ),
        ("Auth", include_str!("../runtime/Auth.java")),
        ("ModelFormat", include_str!("../runtime/ModelFormat.java")),
        (
            "OptionalValue",
            include_str!("../runtime/OptionalValue.java"),
        ),
        ("ServiceError", include_str!("../runtime/ServiceError.java")),
        (
            exception.as_str(),
            include_str!("../runtime/ServiceException.java"),
        ),
        ("NetworkError", include_str!("../runtime/NetworkError.java")),
        ("UnknownUnion", include_str!("../runtime/UnknownUnion.java")),
    ] {
        files.push(file(
            format!("{source}/{name}.java"),
            format!(
                "{header}{}",
                runtime(service, body).replace("Models.Unit", &format!("{package}.model.Unit"))
            ),
        ));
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
    result
}

// Recursive collection aliases require a nominal JVM type to break the cycle.
pub(crate) fn recursive_collection(
    service: &Service,
    start: &ShapeId,
    current: &ShapeId,
    visited: &mut BTreeSet<ShapeId>,
) -> bool {
    if !visited.insert(current.clone()) {
        return false;
    }
    let targets = match service.shape(current) {
        Some(Shape::List(list)) => vec![&list.member.target],
        Some(Shape::Map(map)) => vec![&map.key.target, &map.value.target],
        _ => return false,
    };
    targets
        .into_iter()
        .any(|target| target == start || recursive_collection(service, start, target, visited))
}
