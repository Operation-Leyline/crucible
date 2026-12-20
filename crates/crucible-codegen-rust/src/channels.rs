//! Channels on the server: per channel a handler trait (`on_connect`,
//! `on_message`, `on_disconnect`), a typed sender and connection, and a hidden
//! connect operation. The connect operation is what runs the handshake through
//! the framework's pipeline, so authentication, permissions and middleware
//! apply to a channel exactly as to an operation, once, before it opens.

use std::collections::BTreeMap;

use crucible_ir::ir::{
    Bindings, Channel, DocNotes, Operation, ResponseMode, Segment, Service, Uri,
};
use crucible_ir::{Diagnostics, ShapeId};

use crate::names::{Links, documented, function, literal};
use crate::operations::{marker_for, output_type};

const RT: &str = "::crucible_server_runtime_rust";

/// The suffix of a channel's hidden connect operation.
const CONNECT: &str = "Connect";

/// The names a channel adds to the server namespace.
pub(crate) fn names(channel: &Channel) -> Vec<String> {
    let name = channel.id.name();
    vec![
        format!("{name}{CONNECT}"),
        format!("{name}Handler"),
        format!("{name}Connection"),
        format!("{name}Sender"),
        crate::info::constant(name),
    ]
}

/// The handshake as an operation: a `GET` of the channel's path with no
/// input or output, carrying the channel's authentication and connect
/// requirements.
pub(crate) fn connect_operation(channel: &Channel) -> Operation {
    let segments = channel
        .path
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(|segment| Segment::Literal(segment.to_owned()))
        .collect();
    Operation {
        protocol_headers: BTreeMap::new(),
        response_protocol_headers: BTreeMap::new(),
        internal: channel.internal,
        id: ShapeId::new(
            channel.id.namespace(),
            &format!("{}{CONNECT}", channel.id.name()),
        ),
        auth: channel.auth.clone(),
        anonymous: channel.anonymous,
        resource: None,
        docs: Some(format!(
            "The handshake of the channel `{}`: it runs authentication, permissions and middleware once, before a connection opens.",
            channel.id.name()
        )),
        intent: None,
        notes: DocNotes::default(),
        method: "GET".to_owned(),
        uri: Uri {
            segments,
            query: Vec::new(),
            greedy_labels: Vec::new(),
        },
        status: 200,
        input: None,
        output: None,
        response_mode: ResponseMode::Unary,
        errors: Vec::new(),
        readonly: true,
        idempotent: true,
        idempotency_token: None,
        paginated: None,
        examples: Vec::new(),
        request: Bindings::default(),
        response: Bindings::default(),
        traits: BTreeMap::new(),
        requirements: channel.requirements.clone(),
        sender: None,
        mcp: None,
        granted_by: Vec::new(),
        assigns: None,
        assignment_roles: Vec::new(),
    }
}

pub(crate) fn emit(service: &Service, diagnostics: &mut Diagnostics) -> String {
    let mut out = String::new();
    for channel in &service.channels {
        out.push_str(&items(service, channel, diagnostics));
    }
    out
}

fn items(service: &Service, channel: &Channel, diagnostics: &mut Diagnostics) -> String {
    let name = channel.id.name();
    let connect = connect_operation(channel);
    let permissions = crate::permissions::marker_items(service, &connect, diagnostics);
    let mut out = marker_for(
        service,
        &connect,
        &output_type(service, &connect),
        false,
        &permissions,
    );
    out.push_str(&crate::permissions::obligations(service, &connect));
    let client = service.name_of(&channel.client_message);
    let server = service.name_of(&channel.server_message);
    let constant = crate::info::constant(name);
    out.push('\n');
    documented(
        &mut out,
        Links::top(service, false),
        "",
        channel.docs.as_deref(),
        &channel.notes,
    );
    out.push_str(&format!(
        "pub static {constant}: {RT}::__generated::channel::ChannelInfo = {RT}::__generated::channel::ChannelInfo::new({}, {}, {}, {}, {}, {}, {});\n\n",
        literal(&channel.id.to_string()),
        literal(name),
        literal(&channel.path),
        channel.internal,
        literal(connect.name()),
        literal(&channel.client_message.to_string()),
        literal(&channel.server_message.to_string()),
    ));
    out.push_str(&format!(
        "/// What a connection of `{name}` is, to a handler: its id, the request context of its\n/// handshake and the way to push a [`{server}`] to it.\n#[derive(Clone, Debug)]\npub struct {name}Connection({RT}::channels::Connection);\n\nimpl {name}Connection {{\n    pub fn id(&self) -> &str {{\n        self.0.id()\n    }}\n\n    /// The context of the handshake: the principal authentication attached.\n    /// On the Lambda host a message gets a context of its own, carrying the\n    /// API Gateway authorizer (`ApiGatewayAuthorizer`).\n    pub fn context(&self) -> &::std::sync::Arc<{RT}::Context> {{\n        self.0.context()\n    }}\n\n    /// Pushes `message` to this connection, validated against the model.\n    pub async fn send(&self, message: &{server}) -> ::std::result::Result<(), {RT}::channels::SendError> {{\n        {RT}::channels::send(&**self.0.pusher(), self.0.id(), message).await\n    }}\n\n    /// Closes this connection.\n    pub async fn close(&self) -> ::std::result::Result<(), {RT}::channels::PushError> {{\n        self.0.close().await\n    }}\n\n    /// A sender that can reach any connection of this channel.\n    pub fn sender(&self) -> {name}Sender {{\n        {name}Sender::new(self.0.pusher().clone())\n    }}\n}}\n\n"
    ));
    out.push_str(&format!(
        "/// Pushes [`{server}`] messages to the connections of `{name}` by id, from\n/// anywhere: another request, a queue worker. Delivery is at most once: a\n/// connection that has closed answers [`SendError::Closed`]({RT}::channels::SendError::Closed).\n#[derive(Clone)]\npub struct {name}Sender {{\n    pusher: ::std::sync::Arc<dyn {RT}::channels::Pusher>,\n}}\n\nimpl {name}Sender {{\n    /// A sender over `pusher`: the service's `pusher()` on the HTTP host, the\n    /// `ManagementApiPusher` on Lambda.\n    pub fn new(pusher: ::std::sync::Arc<dyn {RT}::channels::Pusher>) -> Self {{\n        Self {{ pusher }}\n    }}\n\n    pub async fn send(&self, connection_id: &str, message: &{server}) -> ::std::result::Result<(), {RT}::channels::SendError> {{\n        {RT}::channels::send(&*self.pusher, connection_id, message).await\n    }}\n\n    pub async fn close(&self, connection_id: &str) -> ::std::result::Result<(), {RT}::channels::PushError> {{\n        self.pusher.close(connection_id).await\n    }}\n}}\n\n"
    ));
    out.push_str(&format!(
        "/// What a service implements to serve `{name}`.\n///\n/// `on_connect` runs once, after authentication, permissions and middleware\n/// accepted the handshake; refusing it (returning an error) means the connection\n/// never opens. `on_message` receives each validated [`{client}`] with the\n/// connection that sent it. Which connections exist is the service's own record:\n/// keep one in `on_connect` and drop it in `on_disconnect`.\npub trait {name}Handler: {RT}::__generated::WithContext + {RT}::__generated::MaybeSendSync + 'static {{\n    fn on_connect(&self, connection: &{name}Connection) -> impl ::std::future::Future<Output = {RT}::__generated::Result<()>> + {RT}::__generated::MaybeSend {{\n        let _ = connection;\n        async {{ Ok(()) }}\n    }}\n\n    fn on_message(&self, connection: &{name}Connection, message: {client}) -> impl ::std::future::Future<Output = {RT}::__generated::Result<()>> + {RT}::__generated::MaybeSend;\n\n    fn on_disconnect(&self, connection: &{name}Connection) -> impl ::std::future::Future<Output = ()> + {RT}::__generated::MaybeSend {{\n        let _ = connection;\n        async {{}}\n    }}\n}}\n"
    ));
    out
}

/// The registration method of one channel, inside `OperationsBuilder`.
pub(crate) fn registration(channel: &Channel, service: &Service) -> String {
    let name = channel.id.name();
    let connect = format!("{name}{CONNECT}");
    let client = service.name_of(&channel.client_message);
    let method = function(name);
    format!(
        "    /// Serves {name} with `implementation`.\n    pub fn {method}<S: {name}Handler>(self, implementation: ::std::sync::Arc<S>) -> Self {{\n        let on_message = implementation.clone();\n        let on_disconnect = implementation.clone();\n        Self(\n            self.0\n                .add::<{connect}, S, _>(implementation, |implementation, _| async move {{\n                    let connection = {RT}::channels::begin_connect()?;\n                    implementation.on_connect(&{name}Connection(connection)).await?;\n                    {RT}::channels::accept_connect();\n                    Ok(())\n                }})\n                .channel(\n                    &{constant},\n                    move |connection, text: ::std::string::String| {{\n                        let implementation = on_message.clone();\n                        async move {{\n                            let message = {RT}::__generated::channel::decode::<model::{client}>(text.as_bytes())\n                                .map_err({RT}::channels::Fault::Message)?;\n                            implementation\n                                .on_message(&{name}Connection(connection), message)\n                                .await\n                                .map_err({RT}::channels::Fault::Handler)\n                        }}\n                    }},\n                    move |connection| {{\n                        let implementation = on_disconnect.clone();\n                        async move {{ implementation.on_disconnect(&{name}Connection(connection)).await }}\n                    }},\n                ),\n        )\n    }}\n\n",
        constant = crate::info::constant(name),
    )
}
