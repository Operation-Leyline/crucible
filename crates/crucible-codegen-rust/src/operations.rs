//! The top level of the generated file: per operation a marker type, its
//! `OperationInfo`, and the trait the service implements; for the service its
//! `ServiceInfo` and the registration functions.

use crucible_ir::ir::{DocNotes, Operation, Segment, Service, Shape};
use crucible_ir::{Diagnostics, ShapeId};

use crate::errors::{error_shapes, info_static};
use crate::info::{constant, custom_traits, members};
use crate::names::{Links, documented, function, literal};

pub(crate) struct Functions {
    pub classify: String,
    pub reject: Option<String>,
    pub internal: Option<String>,
    pub unknown: Option<String>,
}

pub(crate) fn emit(
    service: &Service,
    functions: Functions,
    mcp: bool,
    diagnostics: &mut Diagnostics,
) -> String {
    let mut out = String::new();
    for operation in &service.operations {
        out.push_str(&operation_items(service, operation, diagnostics));
        if function(operation.name()) == "build" {
            diagnostics.push(
                &operation.id,
                "an operation named Build collides with OperationsBuilder::build",
            );
        }
    }
    out.push('\n');
    out.push_str(&functions.classify);
    if let Some(reject) = &functions.reject {
        out.push('\n');
        out.push_str(reject);
    }
    if let Some(internal) = &functions.internal {
        out.push('\n');
        out.push_str(internal);
    }
    if let Some(unknown) = &functions.unknown {
        out.push('\n');
        out.push_str(unknown);
    }
    out.push_str(&service_info(service, &functions, mcp));
    out.push_str(&registration(service));
    out
}

fn operation_static(operation: &Operation) -> String {
    format!("{}_OPERATION", constant(operation.name()))
}

pub(crate) fn input_type(service: &Service, operation: &Operation) -> String {
    operation.input.as_ref().map_or(
        "::crucible_server_runtime_rust::__generated::operation::Unit".to_owned(),
        |id| format!("model::{}", service.name_of(id)),
    )
}

pub(crate) fn output_type(service: &Service, operation: &Operation) -> String {
    operation.output.as_ref().map_or("()".to_owned(), |id| {
        format!("model::{}", service.name_of(id))
    })
}

pub(crate) fn structure<'s>(
    service: &'s Service,
    id: Option<&ShapeId>,
) -> Option<&'s crucible_ir::ir::Structure> {
    match service.shape(id?)? {
        Shape::Structure(structure) => Some(structure),
        _ => None,
    }
}

fn operation_items(service: &Service, op: &Operation, diagnostics: &mut Diagnostics) -> String {
    let name = op.name();
    // REQUIREMENTS and CHECKS go in the marker's impl; obligations beside it.
    let permissions = crate::permissions::marker_items(service, op, diagnostics);
    let mut out = marker(service, op, &output_type(service, op), &permissions);
    out.push_str(&crate::permissions::obligations(service, op));
    out.push_str(&crate::permissions::assignment(service, op));
    // The marker type is what callers name, so it carries `#[deprecated]`. The
    // trait is what a service implements: warning there would only nag the
    // author about an operation they are still required to serve.
    let served = DocNotes {
        deprecated: None,
        ..op.notes.clone()
    };
    documented(
        &mut out,
        Links::top(service, false),
        "",
        op.docs.as_deref(),
        &served,
    );
    let parameter = if op.input.is_some() {
        format!(
            ", input: {}",
            input_type(service, op).trim_start_matches("model::")
        )
    } else {
        String::new()
    };
    let result = if op.response_mode == crucible_ir::ir::ResponseMode::ServerStream {
        format!(
            "::crucible_server_runtime_rust::EventStream<{}>",
            output_type(service, op).trim_start_matches("model::")
        )
    } else {
        output_type(service, op)
            .trim_start_matches("model::")
            .to_owned()
    };
    out.push_str(&format!(
        "pub trait {name}Operation: ::crucible_server_runtime_rust::__generated::WithContext + ::crucible_server_runtime_rust::__generated::MaybeSendSync + 'static {{\n    fn {}(&self{parameter}) -> impl ::std::future::Future<Output = ::crucible_server_runtime_rust::__generated::Result<{}>> + ::crucible_server_runtime_rust::__generated::MaybeSend;\n}}\n",
        function(name),
        result,
    ));
    out
}

/// The server's marker: [`marker_for`] with its permission items.
fn marker(service: &Service, op: &Operation, output_ty: &str, permissions: &str) -> String {
    marker_for(service, op, output_ty, false, permissions)
}

/// The marker type, its `OperationInfo` and its `Operation` impl, with
/// `output_ty` as the output type: a client reads a missing output as `Unit`.
/// `server_items` are the server's own associated items (requirements).
pub(crate) fn marker_for(
    service: &Service,
    op: &Operation,
    output_ty: &str,
    client: bool,
    server_items: &str,
) -> String {
    let name = op.name();
    let mut out = String::from("\n");
    documented(
        &mut out,
        Links::top(service, client),
        "",
        op.docs.as_deref(),
        &op.notes,
    );
    out.push_str(&format!("pub struct {name};\n\n"));

    let path: Vec<String> = op
        .uri
        .segments
        .iter()
        .map(|segment| match segment {
            Segment::Literal(text) => {
                format!(
                    "::crucible_server_runtime_rust::__generated::operation::Segment::Literal({})",
                    literal(text)
                )
            }
            Segment::Label(label) => {
                let kind = if op.uri.greedy_labels.contains(label) {
                    "GreedyLabel"
                } else {
                    "Label"
                };
                format!(
                    "::crucible_server_runtime_rust::__generated::operation::Segment::{kind}({})",
                    literal(label)
                )
            }
        })
        .collect();
    let query = op
        .uri
        .query
        .iter()
        .map(|(name, value)| {
            let value = value.as_ref().map_or("None".to_owned(), |value| {
                format!("Some({})", literal(value))
            });
            format!("({}, {value})", literal(name))
        })
        .collect::<Vec<_>>()
        .join(", ");
    let input = structure(service, op.input.as_ref())
        .map_or("&[]".to_owned(), |s| members(service, s, &op.request));
    let output = structure(service, op.output.as_ref())
        .map_or("&[]".to_owned(), |s| members(service, s, &op.response));
    let errors: Vec<String> = op
        .errors
        .iter()
        .map(|id| {
            let Shape::Structure(shape) = service.shape(id).expect("lowered error") else {
                unreachable!("error is a structure");
            };
            literal(
                &shape
                    .error
                    .as_ref()
                    .expect("lowered error metadata")
                    .wire_code,
            )
        })
        .collect();
    let resource = op.resource.as_ref().map_or("None".to_owned(), |id| {
        format!("Some({})", literal(service.name_of(id)))
    });
    let token = op
        .idempotency_token
        .as_ref()
        .map_or("None".to_owned(), |token| {
            format!("Some({})", literal(token))
        });
    // A sender-signed operation (decision 81) says who calls it.
    let mut sender = op.sender.as_ref().map_or(String::new(), |sender| {
        format!(".with_sender({})", literal(&sender.name))
    });
    if op.response_mode == crucible_ir::ir::ResponseMode::ServerStream {
        sender.push_str(".with_server_stream()");
    }
    out.push_str(&format!(
        "static {}: ::crucible_server_runtime_rust::__generated::OperationInfo = ::crucible_server_runtime_rust::__generated::operation_info(\n    {},\n    {},\n    {resource},\n    {},\n    &[{}],\n    &[{query}],\n    {},\n    {input},\n    {output},\n    &[{}],\n    {},\n    {},\n    {},\n    {token},\n    {},\n){sender};\n\n",
        operation_static(op),
        literal(&op.id.to_string()),
        literal(name),
        literal(&op.method),
        path.join(", "),
        op.status,
        errors.join(", "),
        op.readonly,
        op.idempotent,
        op.internal,
        custom_traits(&op.traits),
    ));
    let auth = op
        .auth
        .iter()
        .filter_map(|id| service.auth_schemes.get(id))
        .map(|scheme| {
            let crucible_ir::ir::AuthScheme::Bearer = scheme;
            "::crucible_server_runtime_rust::__generated::operation::AuthScheme::Bearer"
        })
        .collect::<Vec<_>>()
        .join(", ");
    let mut auth = format!(
        "    const AUTH_SCHEMES: ::std::option::Option<&'static [::crucible_server_runtime_rust::__generated::operation::AuthScheme]> = Some(&[{auth}]);\n"
    );
    if !client {
        auth.push_str(&pagination_items(service, op));
        auth.push_str(&idempotency_items(service, op, output_ty));
        auth.push_str(server_items);
    }
    auth.push_str(&wire(service));
    if op.input.is_none() {
        auth.push_str("    const HAS_INPUT: bool = false;\n");
    }
    if op.output.is_none() {
        auth.push_str("    const HAS_OUTPUT: bool = false;\n");
    }
    // The marker is `#[deprecated]` for callers; the framework wiring below is
    // generated code that must name it regardless.
    let allow = if op.notes.deprecated.is_some() {
        "#[allow(deprecated)]\n"
    } else {
        ""
    };
    out.push_str(&format!(
        "{allow}impl ::crucible_server_runtime_rust::__generated::Operation for {name} {{\n    const AUTH_BEARER: bool = {};\n{auth}    const INFO: &'static ::crucible_server_runtime_rust::__generated::OperationInfo = &{};\n    type Input = {};\n    type Output = {};\n}}\n\n",
        op.auth.iter().any(|id| service.is_bearer(id)),
        operation_static(op),
        input_type(service, op),
        output_ty,
    ));
    out
}

/// A marker's wire description when it differs from the defaults: the release
/// a generated client names in the configured release header.
fn wire(service: &Service) -> String {
    let mut out = service.api_version.as_ref().map_or_else(String::new, |version| {
        format!(
            "    const API_VERSION: ::std::option::Option<&'static str> = ::std::option::Option::Some({});\n",
            literal(version)
        )
    });
    if service.version_header.is_some() {
        out.push_str(&format!(
            "    const API_VERSION_HEADER: &'static str = {};\n",
            literal(&service.version_header().to_ascii_lowercase())
        ));
    }
    out
}

fn service_info(service: &Service, functions: &Functions, mcp: bool) -> String {
    let operations: Vec<String> = service
        .operations
        .iter()
        .map(|op| format!("&{}", operation_static(op)))
        .collect();
    let errors: Vec<String> = error_shapes(service)
        .into_iter()
        .map(|(id, _)| format!("&errors::{}", info_static(service.name_of(id))))
        .collect();
    let option = |present: bool, name: &str| {
        if present {
            format!("Some({name})")
        } else {
            "None".to_owned()
        }
    };
    let mcp_tools = if mcp { "Some(MCP_TOOLS)" } else { "None" };
    let mut version_settings = service
        .version_header
        .as_ref()
        .map_or_else(String::new, |name| {
            format!("\n.with_version_header({})", literal(name))
        });
    if service.unversioned == crucible_ir::ir::UnversionedPolicy::Required {
        version_settings.push_str("\n.with_unversioned_required()");
    }
    format!(
        "\n/// The service, as the framework sees it.\npub static SERVICE: ::crucible_server_runtime_rust::__generated::ServiceInfo = ::crucible_server_runtime_rust::__generated::service_info(\n    {},\n    {},\n    {mcp_tools},\n    &[\n        {}{}\n    ],\n    &[{}],\n    classify,\n    {},\n    {},\n    {},\n){}{}{};\n",
        literal(&service.id.to_string()),
        literal(&service.version),
        operations.join(",\n        "),
        if operations.is_empty() { "" } else { "," },
        errors.join(", "),
        option(functions.reject.is_some(), "reject"),
        option(functions.internal.is_some(), "internal"),
        option(functions.unknown.is_some(), "unknown"),
        crate::permissions::registry(service),
        crate::permissions::not_found(service),
        version_settings,
    )
}

fn registration(service: &Service) -> String {
    let mut out = String::from(
        "\n/// Registers implementations one operation at a time, for a service split\n/// across several types. `build` names any operation left out.\npub struct OperationsBuilder(::crucible_server_runtime_rust::__generated::OperationsBuilder);\n\nimpl OperationsBuilder {\n",
    );
    for op in &service.operations {
        let method = function(op.name());
        let add = if op.response_mode == crucible_ir::ir::ResponseMode::ServerStream {
            "add_stream"
        } else {
            "add"
        };
        let call = if op.input.is_some() {
            format!("|implementation, input| async move {{ implementation.{method}(input).await }}")
        } else {
            format!("|implementation, _| async move {{ implementation.{method}().await }}")
        };
        out.push_str(&format!(
            "    /// Serves {name} with `implementation`.\n{allow}    pub fn {method}<S: {name}Operation>(self, implementation: ::std::sync::Arc<S>) -> Self {{\n        Self(self.0.{add}::<{name}, S, _>(implementation, {call}))\n    }}\n\n",
            name = op.name(),
            allow = if op.notes.deprecated.is_some() {
                "    #[allow(deprecated)]\n"
            } else {
                ""
            },
        ));
    }
    for channel in &service.channels {
        out.push_str(&crate::channels::registration(channel, service));
    }
    out.push_str(
        "    pub fn build(self) -> ::std::result::Result<::crucible_server_runtime_rust::__generated::Operations, ::crucible_server_runtime_rust::__generated::MissingOperations> {\n        self.0.build()\n    }\n}\n\n",
    );
    if let (true, Some(release)) = (service.versions.is_empty(), &service.api_version) {
        // One release: its clients name it, and any other is refused.
        out.push_str(&format!(
            "pub fn builder() -> OperationsBuilder {{\n    OperationsBuilder(::crucible_server_runtime_rust::__generated::Operations::builder(&SERVICE).versions(::crucible_server_runtime_rust::__generated::versioning::ApiVersion::new(0, {}), &[]))\n}}\n\n",
            literal(release)
        ));
    } else if service.versions.is_empty() {
        out.push_str("pub fn builder() -> OperationsBuilder {\n    OperationsBuilder(::crucible_server_runtime_rust::__generated::Operations::builder(&SERVICE))\n}\n\n");
    } else {
        // The older versions are served by the same implementations.
        out.push_str("pub fn builder() -> OperationsBuilder {\n    OperationsBuilder(versions::register(::crucible_server_runtime_rust::__generated::Operations::builder(&SERVICE)))\n}\n\n");
    }
    let mut bounds: Vec<String> = service
        .operations
        .iter()
        .map(|op| format!("{}Operation", op.name()))
        .collect();
    let mut calls: String = service
        .operations
        .iter()
        .map(|op| format!("\n        .{}(implementation.clone())", function(op.name())))
        .collect();
    for channel in &service.channels {
        bounds.push(format!("{}Handler", channel.id.name()));
        calls.push_str(&format!(
            "\n        .{}(implementation.clone())",
            function(channel.id.name())
        ));
    }
    // Older versions' hooks, for a model with migrations that need them.
    if !service.versions.is_empty() {
        bounds.push("versions::Migrations".to_owned());
        calls.push_str("\n        .migrations(implementation.clone())");
    }
    let implementation = if service.operations.is_empty()
        && service.channels.is_empty()
        && service.versions.is_empty()
    {
        "_implementation"
    } else {
        "implementation"
    };
    out.push_str(&format!(
        "/// Every operation, served by one type: checked at compile time.\npub fn operations<T>({implementation}: ::std::sync::Arc<T>) -> ::crucible_server_runtime_rust::__generated::Operations\nwhere\n    T: {},\n{{\n    builder(){calls}\n        .build()\n        .expect(\"every operation is registered\")\n}}\n",
        bounds.join(" + ")
    ));
    out
}

/// `IDEMPOTENCY_TOKEN` for an operation with an idempotency token, naming
/// the member as the model does and as the input's JSON form does, and
/// `OUTPUT_FROM_JSON` when its output does not stream, so a server extension
/// can answer a retry with an earlier attempt's output. Only these operations
/// get the reader: nothing else replays.
fn idempotency_items(service: &Service, op: &Operation, output_ty: &str) -> String {
    let Some(token) = &op.idempotency_token else {
        return String::new();
    };
    let wire = structure(service, op.input.as_ref())
        .and_then(|s| s.member(token))
        .map_or(token.as_str(), |m| m.name.as_str());
    if op.response_mode == crucible_ir::ir::ResponseMode::ServerStream {
        return format!(
            "    const IDEMPOTENCY_TOKEN: ::std::option::Option<::crucible_server_runtime_rust::__generated::operation::PaginationMember> = Some(::crucible_server_runtime_rust::__generated::operation::PaginationMember {{ name: {} }});\n",
            literal(wire)
        );
    }
    format!(
        "    const IDEMPOTENCY_TOKEN: ::std::option::Option<::crucible_server_runtime_rust::__generated::operation::PaginationMember> = ::std::option::Option::Some(::crucible_server_runtime_rust::__generated::operation::PaginationMember {{ name: {} }});\n    const OUTPUT_FROM_JSON: ::std::option::Option<::crucible_server_runtime_rust::__generated::operation::OutputFromJson<Self::Output>> = ::std::option::Option::Some(::crucible_server_runtime_rust::__generated::serde_json::from_value::<{output_ty}>);\n",
        literal(wire)
    )
}

/// `PAGINATION` for a `@paginated` operation, naming each input member as
/// the model does and as the input's JSON form does, so a server extension
/// can read the token without knowing the input's type.
fn pagination_items(service: &Service, op: &Operation) -> String {
    let Some(paginated) = &op.paginated else {
        return String::new();
    };
    let input = structure(service, op.input.as_ref());
    let member = |name: &str| {
        format!(
            "::crucible_server_runtime_rust::__generated::operation::PaginationMember {{ name: {} }}",
            literal(name)
        )
    };
    let page_size = paginated
        .page_size
        .as_deref()
        .map_or("::std::option::Option::None".to_owned(), |name| {
            format!("::std::option::Option::Some({})", member(name))
        });
    // crucible-ir accepts a string or a map token.
    let token_map = input
        .and_then(|s| s.member(&paginated.input_token))
        .and_then(|m| service.shape(&m.target))
        .is_some_and(|shape| matches!(shape, Shape::Map(_)));
    let max_length = input
        .and_then(|s| s.member(&paginated.input_token))
        .and_then(|m| m.constraints.length.as_ref())
        .and_then(|length| length.max);
    let max_length = max_length.map_or("::std::option::Option::None".to_owned(), |max| {
        format!("::std::option::Option::Some({max})")
    });
    format!(
        "    const PAGINATION: ::std::option::Option<::crucible_server_runtime_rust::__generated::operation::Pagination> = ::std::option::Option::Some(::crucible_server_runtime_rust::__generated::operation::Pagination {{ input_token: {}, page_size: {page_size}, input_token_map: {token_map}, input_token_max_length: {max_length} }});
",
        member(&paginated.input_token)
    )
}
