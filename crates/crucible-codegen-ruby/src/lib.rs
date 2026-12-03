//! Ruby gem generation from the shared, lowered IR.
mod links;
mod models;
mod names;
mod permissions;
mod roles;
mod snippet;
mod surface;

use crucible_codegen_common::docs;
use crucible_ir::{
    Diagnostics,
    ir::{Operation, Service, Shape},
};
use names::{constant, field, literal};

fn client_docs(service: &Service, client_name: &str) -> String {
    let mut text = format!(
        "Client for the {} service.\n\n",
        service
            .title
            .as_deref()
            .unwrap_or_else(|| service.id.name())
    );
    if let Some(service_docs) = &service.docs {
        text.push_str(&links::escape_block(service, service_docs));
        text.push_str("\n\n");
    }
    text.push_str(&format!(
        "Create one `{client_name}` and share it: it is safe to call from many threads at once, and it keeps its HTTP connection open between calls. Call {{#close}} when finished. Every operation blocks until it completes and reports failure as a `ServiceException` for a service response, a {{Runtime::NetworkError}} when no response arrives, a {{Runtime::DeadlineError}} when the call outlasts {{Runtime::ClientConfig#timeout}}, or a {{Runtime::CancelledError}}."
    ));
    if has_streams(service) {
        text = text.replace(
            "Every operation blocks until it completes and reports failure",
            "Unary calls block until completion. Streaming calls return after opening. A call reports failure",
        );
    }
    docs::line_comment(
        "  ",
        "#",
        &text.replace(
            "ServiceException",
            &crucible_codegen_common::service_exception_name(service),
        ),
    )
}

fn operation_docs(
    service: &Service,
    op: &crucible_ir::ir::Operation,
    input: Option<&str>,
    output: &str,
    pages: bool,
) -> String {
    let token = op.idempotency_token.as_deref().map(field);
    let mut text = String::new();
    if let Some(summary) = &op.docs {
        text.push_str(&links::escape_block(service, summary));
        text.push_str("\n\n");
    }
    text.push_str(&docs::operation_notes(op, token.as_deref()).join("\n\n"));
    for sentence in docs::requirement_notes(service, op) {
        text.push_str("\n\n");
        text.push_str(&sentence);
    }
    for note in docs::note_paragraphs_block(&op.notes) {
        text.push_str("\n\n");
        text.push_str(&note);
    }
    let streaming = op.response_mode == crucible_ir::ir::ResponseMode::ServerStream;
    if streaming {
        text.push_str("\n\nPass a block to close the stream on exit, or explicitly close the returned stream.");
    }
    if pages {
        text.push_str(
            "\n\nThis operation is paginated: use the `_pages` variant to read every page.",
        );
    }
    text.push('\n');
    if let Some(deprecated) = &op.notes.deprecated {
        text.push_str(&format!(
            "\n@deprecated {}",
            docs::escape_block(&deprecated.note())
        ));
    }
    if let Some(input) = input {
        text.push_str(&format!("\n@param input [{input}] the request to send"));
    }
    text.push_str(
        "\n@param cancellation [Runtime::CancellationToken, nil] cancels the call when cancelled",
    );
    if streaming {
        text.push_str(&format!(
            "\n@yieldparam events [{output}] the opened stream\n@return [{output}] when called without a block\n@return [Object] the block's result when called with a block"
        ));
    } else {
        text.push_str(&format!("\n@return [{output}] the service's response"));
    }
    for name in docs::operation_errors(service, op) {
        text.push_str(&format!("\n@raise [{name}]"));
    }
    text.push_str("\n@raise [Runtime::ServiceException] for any other error response");
    docs::line_comment(
        "    ",
        "#",
        &text.replace(
            "ServiceException",
            &crucible_codegen_common::service_exception_name(service),
        ),
    )
}
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

pub use surface::{guide_document, surface};

/// The client class: the service name plus `Client`, under the module.
fn client_name(service: &Service) -> String {
    format!("{}Client", service.id.name())
}
/// An operation's method on the client.
fn operation_method(op: &Operation) -> String {
    field(op.name())
}
/// The method enumerating every page of a paginated operation's `method`.
fn pages_method(method: &str) -> String {
    format!("{method}_pages")
}

pub struct Options {
    pub package_name: String,
    pub module_name: String,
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

fn diagnose(service: &Service, options: &Options) -> Diagnostics {
    let mut diagnostics = Diagnostics::default();
    crucible_codegen_common::check_streaming_encoding_bindings(service, &mut diagnostics);
    if !options
        .package_name
        .starts_with(|c: char| c.is_ascii_lowercase())
        || !options
            .package_name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    {
        diagnostics.push(
            &service.id,
            "Ruby package name must be a lowercase require identifier",
        );
    }
    if !names::root_module(&options.module_name) {
        diagnostics.push(&service.id, "Ruby module name must be a valid constant");
    }
    let mut files = BTreeSet::new();
    let mut constants = BTreeSet::from(["Registry", "Runtime"].map(str::to_owned));
    let client_name = client_name(service);
    if !constant(&client_name) {
        diagnostics.push(
            &service.id,
            "Ruby service client name must be a valid constant",
        );
    }
    constants.insert(client_name);
    for (id, shape) in &service.shapes {
        if !matches!(
            shape,
            Shape::Structure(_) | Shape::Union(_) | Shape::Enum(_) | Shape::IntEnum(_)
        ) {
            continue;
        }
        let name = service.name_of(id);
        if !constant(name) || !constants.insert(name.to_owned()) || !files.insert(field(name)) {
            diagnostics.push(id, "invalid or colliding Ruby model name");
        }
        match shape {
            Shape::Structure(structure) => {
                let mut members = BTreeSet::new();
                for member in &structure.members {
                    let name = field(&member.name);
                    if structure.error.is_some()
                        && service.error_docs_base.is_some()
                        && name == "doc_url"
                    {
                        diagnostics.push(
                            &id.with_member(&member.name),
                            "Ruby error member collides with generated documentation accessor doc_url",
                        );
                    }
                    if !names::method(&name) || !members.insert(name) {
                        diagnostics
                            .push(&id.with_member(&member.name), "Ruby member name collision");
                    }
                }
            }
            Shape::Union(union) => {
                let mut variants = BTreeSet::from(["Unknown".to_owned()]);
                for member in &union.members {
                    let name = models::variant(&member.name);
                    if !constant(&name) || !variants.insert(name) {
                        diagnostics.push(
                            &id.with_member(&member.name),
                            "Ruby union variant name collision",
                        );
                    }
                }
            }
            Shape::Enum(_) | Shape::IntEnum(_) => {
                let mut values = BTreeSet::new();
                let constants = match shape {
                    Shape::Enum(e) => e.values.iter().map(|value| &value.name).collect::<Vec<_>>(),
                    Shape::IntEnum(e) => e.values.iter().map(|value| &value.name).collect(),
                    _ => unreachable!(),
                };
                for value in constants {
                    let name = models::enum_constant(value);
                    if !constant(&name) || !values.insert(name) {
                        diagnostics.push(id, "Ruby enum constant name collision");
                    }
                }
            }
            _ => {}
        }
    }
    permissions::check_names(service, &mut diagnostics);
    roles::check_names(service, &mut diagnostics);
    let mut methods = BTreeSet::from(["close".to_owned(), "call".to_owned(), "pages".to_owned()]);
    for op in &service.operations {
        let name = operation_method(op);
        let pages = op.paginated.is_some().then(|| pages_method(&name));
        for method in std::iter::once(name).chain(pages) {
            if !names::method(&method) || !methods.insert(method) {
                diagnostics.push(&op.id, "Ruby operation name collision");
            }
        }
    }
    diagnostics
}

pub fn capabilities() -> crucible_ir::Capabilities {
    use crucible_ir::Feature;
    crucible_ir::Capabilities::new([
        Feature::NonBlobPayload,
        Feature::MediaTypeHeaders,
        Feature::ErrorPayload,
        Feature::ErrorDocumentation,
        Feature::VersionHeader,
        Feature::UnversionedRequired,
        Feature::GreedyLabels,
        Feature::IntEnum,
        Feature::BigInteger,
        Feature::BigDecimal,
        Feature::Sparse,
        Feature::Clearable,
        Feature::ServerStreaming,
    ])
}

fn has_streams(service: &Service) -> bool {
    service
        .operations
        .iter()
        .any(|op| op.response_mode == crucible_ir::ir::ResponseMode::ServerStream)
}

pub fn emit(service: &Service, options: &Options) -> Result<Vec<File>, Diagnostics> {
    service.require_capabilities(&capabilities())?;
    crucible_codegen_common::check_service_exception_name(service)?;
    let diagnostics = diagnose(service, options);
    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }
    let client_name = client_name(service);
    let package = &options.package_name;
    let module = &options.module_name;
    let schema =
        serde_json::to_string(&crucible_codegen_common::schema(service, field)).expect("schema");
    let mut files = models::emit(service, options);
    files.push(File {
        path: format!("lib/{package}/schema.json"),
        contents: schema.clone(),
    });
    files.push(File {
        path: "crucible.json".into(),
        contents: serde_json::to_string_pretty(&serde_json::json!({
            "generatorVersion":env!("CARGO_PKG_VERSION"), "service":service.id.to_string(),
            "serviceVersion":service.version,"packageVersion":options.package_version,
            "schemaSha256":format!("{:x}",Sha256::digest(schema.as_bytes()))
        }))
        .expect("provenance"),
    });
    let streaming = has_streams(service);
    let (json_min, zlib) = if streaming {
        ("2.19.2", "  spec.add_dependency 'zlib', '>= 2.1', '< 4'\n")
    } else {
        ("2.7", "")
    };
    files.push(File {path:format!("{package}.gemspec"), contents:format!("# frozen_string_literal: true\nGem::Specification.new do |spec|\n  spec.name = {}\n  spec.version = {}\n  spec.summary = {}\n  spec.authors = ['Package maintainers']\n  spec.required_ruby_version = '>= 3.3', '< 5'\n  spec.files = Dir['lib/**/*', 'sig/**/*', 'crucible.json', '.yardopts', 'README.md', 'AGENTS.md']\n  spec.require_paths = ['lib']\n  spec.add_dependency 'json', '>= {json_min}', '< 3'\n  spec.add_dependency 'net-http', '>= 0.4', '< 1'\n  spec.add_dependency 'base64', '>= 0.2', '< 1'\n  spec.add_dependency 'date', '>= 3.3', '< 4'\n  spec.add_dependency 'time', '>= 0.3', '< 1'\n  spec.add_dependency 'securerandom', '>= 0.3', '< 1'\n  spec.add_dependency 'openssl', '>= 3.0', '< 5'\n  spec.add_dependency 'bigdecimal', '>= 3.1', '< 5'\n{zlib}end\n",literal(package),literal(&options.package_version),literal(&format!("Generated {} client",service.name_of(&service.id))))});
    // The doc comments are Markdown (model documentation is CommonMark);
    // the generated README is the reference's front page.
    files.push(File {
        path: ".yardopts".into(),
        contents: "--markup markdown\n--no-private\n--readme README.md\nlib/**/*.rb\n".into(),
    });
    let mut entry = String::from("# frozen_string_literal: true\n");
    if streaming {
        // Select a patched strict parser even when consumers load the source directly.
        entry.push_str(&format!("gem 'json', '>= {json_min}', '< 3'\n"));
    }
    for (name, source) in [
        ("unit", include_str!("../runtime/unit.rb")),
        ("describe", include_str!("../runtime/describe.rb")),
        ("json_number", include_str!("../runtime/json_number.rb")),
        ("exact_json", include_str!("../runtime/exact_json.rb")),
        ("json_value", include_str!("../runtime/json_value.rb")),
        ("timestamp", include_str!("../runtime/timestamp.rb")),
        ("wire_context", include_str!("../runtime/wire_context.rb")),
        ("wire_codec", include_str!("../runtime/wire_codec.rb")),
        (
            "error_metadata",
            include_str!("../runtime/error_metadata.rb"),
        ),
        ("service_error", include_str!("../runtime/service_error.rb")),
        (
            "cancellation_token",
            include_str!("../runtime/cancellation_token.rb"),
        ),
        ("call_scope", include_str!("../runtime/call_scope.rb")),
        (
            "authentication",
            include_str!("../runtime/authentication.rb"),
        ),
        ("client_config", include_str!("../runtime/client_config.rb")),
        ("http_request", include_str!("../runtime/http_request.rb")),
        ("http_response", include_str!("../runtime/http_response.rb")),
        (
            "net_http_transport",
            include_str!("../runtime/net_http_transport.rb"),
        ),
        (
            "client_runtime",
            include_str!("../runtime/client_runtime.rb"),
        ),
    ] {
        entry.push_str(&format!("require_relative '{package}/runtime/{name}'\n"));
        files.push(File {
            path: format!("lib/{package}/runtime/{name}.rb"),
            contents: runtime(service, source).replace("CrucibleGenerated", module),
        });
    }
    if has_streams(service) {
        for (name, source) in [
            (
                "stream_protocol_error",
                include_str!("../runtime/stream_protocol_error.rb"),
            ),
            (
                "net_http_stream",
                include_str!("../runtime/net_http_stream.rb"),
            ),
            (
                "response_stream",
                include_str!("../runtime/response_stream.rb"),
            ),
        ] {
            entry.push_str(&format!("require_relative '{package}/runtime/{name}'\n"));
            files.push(File {
                path: format!("lib/{package}/runtime/{name}.rb"),
                contents: source.replace("CrucibleGenerated", module),
            });
        }
    }
    // The registry's record types, only for a client that has a registry.
    if permissions::present(service) {
        for (name, source) in permissions::RUNTIME {
            entry.push_str(&format!("require_relative '{package}/runtime/{name}'\n"));
            files.push(File {
                path: format!("lib/{package}/runtime/{name}.rb"),
                contents: source.replace("CrucibleGenerated", module),
            });
        }
    }
    // The role registry's record types, only for a client that has one.
    if roles::present(service) {
        for (name, source) in roles::RUNTIME {
            entry.push_str(&format!("require_relative '{package}/runtime/{name}'\n"));
            files.push(File {
                path: format!("lib/{package}/runtime/{name}.rb"),
                contents: source.replace("CrucibleGenerated", module),
            });
        }
    }
    let exception = crucible_codegen_common::service_exception_name(service);
    entry.push_str(&format!(
        "module {module}\n  {exception} = Runtime::{exception}\nend\n"
    ));
    for file in &files {
        if let Some(model) = file.path.strip_prefix(&format!("lib/{package}/models/")) {
            entry.push_str(&format!(
                "require_relative '{package}/models/{}'\n",
                model.trim_end_matches(".rb")
            ));
        }
    }
    entry.push_str(&format!("module {module}\n  def self.codec\n    @codec ||= Runtime::WireCodec.new(Runtime::ExactJson.decode(::File.read(::File.join(__dir__, '{package}/schema.json'))), Registry::TYPES)\n  end\nend\n"));
    // Its own module, so a model named `GraphPermission` or `PERMISSIONS`
    // cannot collide with a permission's name.
    if permissions::present(service) {
        files.push(File {
            path: format!("lib/{package}/permissions.rb"),
            contents: permissions::emit(service, module),
        });
        entry.push_str(&format!("require_relative '{package}/permissions'\n"));
    }
    // The role registry (docs/roles.md §7 "Clients"), its own module too.
    if roles::present(service) {
        files.push(File {
            path: format!("lib/{package}/roles.rb"),
            contents: roles::emit(service, module),
        });
        entry.push_str(&format!("require_relative '{package}/roles'\n"));
    }
    entry.push_str(&format!("require_relative '{package}/client'\n"));
    let mut client = format!(
        "# frozen_string_literal: true\nmodule {module}\n{}  class {client_name}\n{}    def initialize(config = Runtime::ClientConfig.new)\n      @runtime = Runtime::ClientRuntime.new(config, ::{module}.codec, endpoint: {})\n    end\n    # Releases the HTTP connection this client created. A transport passed in the configuration is left open.\n    def close = @runtime.close\n",
        client_docs(service, &client_name),
        docs::line_comment(
            "    ",
            "#",
            "Creates a client. Without a `config`, the generated endpoint is used and no credentials are sent; see {Runtime::ClientConfig} for credentials, retries, timeouts and the transport.\n\n@param config [Runtime::ClientConfig]\n@raise [ArgumentError] when the endpoint or another setting is invalid"
        ),
        literal(options.endpoint.as_deref().unwrap_or(""))
    );
    for op in &service.operations {
        let name = operation_method(op);
        let input = if op.input.is_some() { "input, " } else { "" };
        let value = if op.input.is_some() {
            "input"
        } else {
            "Runtime::Unit.new"
        };
        let input_type = op.input.as_ref().map(|id| service.name_of(id).to_string());
        let output_type = op.output.as_ref().map_or_else(
            || "Runtime::Unit".to_string(),
            |id| service.name_of(id).to_string(),
        );
        let streaming = op.response_mode == crucible_ir::ir::ResponseMode::ServerStream;
        let documented_output = if streaming {
            format!("Runtime::ResponseStream<{output_type}>")
        } else {
            output_type.clone()
        };
        client.push_str(&operation_docs(
            service,
            op,
            input_type.as_deref(),
            &documented_output,
            op.paginated.is_some(),
        ));
        let op_name = literal(op.name());
        if streaming {
            client.push_str(&format!("    def {name}({input}cancellation: nil, &block)\n      @runtime.stream({op_name}, {value}, cancellation: cancellation, &block)\n    end\n"));
        } else {
            client.push_str(&format!("    def {name}({input}cancellation: nil)\n      @runtime.call({op_name}, {value}, cancellation: cancellation)\n    end\n"));
        }
        if op.paginated.is_some() {
            client.push_str(&docs::line_comment("    ", "#", &format!("Every page of {{#{name}}}, following the pagination token until the service stops returning one. Returns an `Enumerator`; the call for each page is made as it is consumed, so each can fail.\n\n@param input [{}] the request for the first page\n@param cancellation [Runtime::CancellationToken, nil]\n@return [Enumerator<{output_type}>]", input_type.as_deref().unwrap_or("Runtime::Unit"))));
            client.push_str(&format!("    def {}(input, cancellation: nil)\n      @runtime.pages({}, input, cancellation: cancellation)\n    end\n",pages_method(&name), literal(op.name())));
        }
    }
    client.push_str("  end\nend\n");
    files.push(File {
        path: format!("lib/{package}/client.rb"),
        contents: client,
    });
    files.push(File {
        path: format!("lib/{package}.rb"),
        contents: entry,
    });
    files.extend(package_docs(service, options));
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

/// The gem's generated `README.md` and `AGENTS.md`.
fn package_docs(service: &Service, options: &Options) -> [File; 2] {
    use crucible_codegen_common::guide;
    let surface = surface::surface(service, options);
    let facts = snippet::guide(service, options);
    [
        File {
            path: guide::README.to_owned(),
            contents: guide::readme(service, &surface, &facts),
        },
        File {
            path: guide::AGENTS.to_owned(),
            contents: guide::agents(service, &surface, &facts),
        },
    ]
}

fn runtime(service: &Service, source: &str) -> String {
    let mut source = crucible_codegen_common::service_exception_runtime(service, source);
    if service.error_docs_base.is_some() {
        source = source.replace(
            "valid_error_object = response.body.each_byte.all? { |byte| byte == 32 || byte == 9 || byte == 13 || byte == 10 }",
            "empty_error_body = response.body.each_byte.all? { |byte| byte == 32 || byte == 9 || byte == 13 || byte == 10 }\n        valid_error_object = empty_error_body",
        ).replace(
            "body = if payload then {payload[0] => payload_value(target, traits, response.body)}",
            "body = if payload then (traits['payloadKind'] == 'document' && empty_error_body ? {} : {payload[0] => payload_value(target, traits, response.body)})",
        ).replace(
            ":retryable, :throttling) do", ":retryable, :throttling, :doc_url) do",
        ).replace(
            "retryable: false, throttling: false)", "retryable: false, throttling: false, doc_url: nil)",
        ).replace(
            "throttling: traits&.fetch('throttling', false) == true)",
            "throttling: traits&.fetch('throttling', false) == true, doc_url: documentation && documentation.fetch('url').freeze)",
        ).replace(
            "@codec.error(target, object, metadata)",
            "@codec.error(target, object, documented_metadata(metadata, documentation, object))",
        );
    }
    let mut include = true;
    let mut result = String::new();
    for line in source.lines() {
        match line.trim() {
            "# BEGIN ERROR DOCUMENTATION" => include = service.error_docs_base.is_some(),
            "# BEGIN SERVER STREAMING" => include = has_streams(service),
            "# END ERROR DOCUMENTATION" | "# END SERVER STREAMING" => include = true,
            _ if include => {
                result.push_str(line);
                result.push('\n');
            }
            _ => {}
        }
    }
    result
}
