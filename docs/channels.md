# Channels

A channel models a WebSocket connection that carries typed JSON messages in
both directions. The compiler checks channel declarations and publishes them
in `describe.json` and the OpenAPI extension `x-crucible-channels`. The Rust
server serves them on the `http` and `lambda` hosts, and the Rust client
connects to them ([Serving a channel](#serving-a-channel)).

## Declare a channel

```cru
service RunnerService {
    version "1"
    protocol json
}

/// Job messages exchanged with a runner.
channel RunnerChannel {
    path "/runner/socket"
    requires bearer
    client message RunnerRequest
    server message RunnerEvent
}

union RunnerRequest {
    hello: Hello
    keepalive: string
}

structure Hello {
    name: string { length 1..64 }
}

union RunnerEvent {
    offer: string
    cancel: string
}
```

Each channel needs one `path`, one `client message` and one `server message`.
The path is a literal absolute URI path such as `/runner/socket`. It must be
unique within the service and distinct from its literal HTTP GET routes.
Use nonempty segments without labels, dot segments, percent escapes, a query,
or a fragment. The root path `/` is also valid.
Use a named union with at least one variant for each direction. Public
channels need a public variant in each union. A message uses the normal JSON union
encoding, for example `{"hello":{"name":"runner-7"}}`.

A service in a single-service package includes the package's channels by
default. The service can select a subset with `channels [RunnerChannel]`.
Use an explicit list when a package declares several services. Declare an
`internal channel` to include it only in the server audience.

Upgrade the CLI, language server, and other snapshot readers before
committing a release snapshot that contains channels.

## Connect authentication and permissions

`requires bearer` selects the existing bearer authenticator for the handshake.
A channel otherwise inherits the service's `auth` setting. Use `anonymous
channel` to allow a connection without credentials in a service that sets a
default scheme.

Authenticated channels can use the same typed `requires` clauses as
operations. For example, `requires connect on Runner(*)` checks the
`connect` permission across all instances of a root `Runner` resource.
`requires connect on Runner by handler` gives the connect handler the
obligation to check the permission on a resource instance it resolves.
Connect requirements have a literal path and no decoded input, so they
cannot bind a message member, use a `when` condition or filter a listing.
When the service declares permissions and the channel needs none, write
`requires none`. [Typed permissions](permissions.md#42-requiring-them)

The host runs authentication, permissions and connect middleware once,
before accepting the connection. Refused connections never open. Message
handlers receive the connection's principal. Put any message-specific checks
in the service contract.

## Validation, limits and delivery

Generated validators check the modeled union and payload constraints
for messages in both directions. The channel message limit is 128 KB
(131,072 bytes). API Gateway also limits individual frames to 32 KB
(32,768 bytes), so larger messages require multiple frames. Its idle timeout
is 10 minutes and its maximum connection lifetime is two hours.
[AWS API Gateway WebSocket quotas](https://docs.aws.amazon.com/apigateway/latest/developerguide/apigateway-execution-service-websocket-limits-table.html)

Delivery is at most once. The transport provides no replay or ordering
across connections. Services define acknowledgments, resume and catch-up
behavior for clients that reconnect.

## Compatibility

| Change | Compatibility |
| --- | --- |
| Add a channel | Safe |
| Remove a channel or change its path | Breaking |
| Add a server message variant | Safe for clients that ignore unknown variants |
| Remove or change an existing server message variant | Breaking |
| Add a client message variant | Safe |
| Remove a client message variant or tighten its input constraints | Breaking |
| Tighten connect authentication or add a permission check | Breaking |

Payloads use the normal directional compatibility checks. If a type is
shared with an HTTP operation, its HTTP contract still applies.

## Serving a channel

The Rust generator writes, per channel `RunnerChannel`:

- `RunnerChannelHandler`, the trait the service implements. `on_connect` runs
  once, after the handshake passed authentication, permissions and
  middleware, and refuses the connection by returning an error.
  `on_message` receives each validated `RunnerRequest` with the
  `RunnerChannelConnection` that sent it. `on_disconnect` runs once when the
  connection ends, however it ends.
- `RunnerChannelSender`, the typed sender: `send(connection_id, &RunnerEvent)`
  validates the message against the model and pushes it from anywhere, such
  as another request or a queue worker. A connection that has closed is
  `SendError::Closed`. A connection handle (`connection.send`) is the same
  sender bound to one id.
- `operations(implementation)` and `OperationsBuilder::runner_channel` take
  the handler beside the operations.

The handshake is an ordinary request to the channel path, so everything an
operation passes through applies to it once: transport and operation
middleware, the authenticator chain, `Permissions` with the channel's
`requires` clauses (the builder refuses a service whose connect requirements
no `Permissions` covers, as it does for an operation), the exception
translator and the service log. A refused handshake answers with its ordinary
status (`401`, `403`) and no WebSocket opens. The handler needs no
connect-time check of its own for what the model declares.

```rust
impl RunnerChannelHandler for Hub {
    async fn on_connect(&self, connection: &RunnerChannelConnection) -> Result<()> {
        // The principal authentication attached to the handshake.
        let principal = connection.context().attribute::<Principal>();
        self.table.insert(connection.id(), principal).await;
        Ok(())
    }

    async fn on_message(&self, connection: &RunnerChannelConnection, message: RunnerRequest) -> Result<()> {
        match message {
            RunnerRequest::Hello(hello) => connection
                .send(&RunnerEvent::Notice(Notice { text: format!("hello {}", hello.name) }))
                .await
                .map_err(|error| Error::internal(error.to_string())),
            _ => Ok(()),
        }
    }

    async fn on_disconnect(&self, connection: &RunnerChannelConnection) {
        self.table.remove(connection.id()).await;
    }
}
```

Which connections exist is the service's own record: keep one in
`on_connect` and drop it in `on_disconnect`. The host keeps none between
invocations.

### The `http` host

A `GET` of the channel path with the WebSocket upgrade headers becomes a
WebSocket after `on_connect` accepted it; any other request to that path is
refused before a handler or authenticator runs. The host holds each socket
in `Crucible::connections()`, which is also `Crucible::pusher()`: build the
sender with `RunnerChannelSender::new(service.pusher())`. It is memory of
this process only, so a service on several instances routes a push to the
instance that holds the socket.

The host closes a connection that sends a binary frame (close code `1003`), a
message that is not JSON, not the union or that breaks a constraint (`1007`),
a message over 128 KB (`1009`), or whose handler fails (`1011`). Messages of
one connection are handled in order. Pushes to a connection queue up to 64
messages; a push to a full outbox waits five seconds, then fails. A write to
a client that stops reading is dropped after 30 seconds, closing the
connection. A handler runs beside the outbox drain, so it can push to its own
connection without waiting on itself.

### The `lambda` host

The Lambda host recognizes API Gateway WebSocket events by
`requestContext.eventType` and `connectionId`, and maps the `$connect`,
`$default` and `$disconnect` routes onto the same handlers:

| Event | Runs | Answer |
| --- | --- | --- |
| `CONNECT` | the handshake pipeline, then `on_connect` | `200`, or the refusal's status (`401`, `403`), which API Gateway returns to the client |
| `MESSAGE` | validation, then `on_message` | `200`; `400` for an invalid message, `413` over 128 KB, `415` for binary, `500` for a failing handler. A refused message also deletes the connection |
| `DISCONNECT` | `on_disconnect` | `200` |

The host keeps nothing between invocations. A message handler gets a new
context per event, carrying `requestContext.authorizer` as an
`ApiGatewayAuthorizer` attribute; to know the principal a connect
authenticated, record it in `on_connect` against the connection id. Use one
WebSocket API per channel; a service with several channels names the one a
function serves in `CRUCIBLE_CHANNEL`.

Pushes go through the Management API. Implement `ManagementApi` over the AWS
SDK's `apigatewaymanagement` client (`PostToConnection`, `DeleteConnection`,
answering `PushError::Gone` for a `GoneException`) and give the builder
`.channel_pusher(Arc::new(ManagementApiPusher(api)))`. `service.pusher()`
then returns it for `RunnerChannelSender::new`, and a send to a connection
that has gone is `SendError::Closed`.

## The Rust client

`RunnerChannelClient::connect(&config)` takes the same `Config` as the
service's client: its endpoint (`http` becomes `ws`, `https` becomes `wss`),
bearer token and headers. A service that refuses the handshake is
`ChannelError::Refused { status, .. }` and nothing opened.

```rust
let mut runner = RunnerChannelClient::connect(&config).await?;
runner.send(&RunnerRequest::Hello(Hello { name: "runner-7".into() })).await?;
while let Some(event) = runner.recv().await {
    match event {
        ChannelEvent::Message(RunnerEvent::Offer(job)) => { /* ... */ }
        ChannelEvent::Reconnected => { /* catch up as the service defines */ }
        ChannelEvent::Closed(_) => break,
        _ => {}
    }
}
```

Messages are validated before they are sent and after they are read. One that
breaks the model arrives as `ChannelEvent::Invalid` and is dropped. The
client pings every four minutes, under API Gateway's idle timeout, and
reconnects with full-jitter back-off (`ChannelConfig::backoff`) whenever the
connection ends, as API Gateway's two-hour limit does. It reports
`Disconnected` and `Reconnected`, asks the token provider again on each
attempt, and stops for good when the service refuses a reconnect with a
client error such as `401`. A send while reconnecting is refused with
`ChannelError::NotConnected`: delivery is at most once, and nothing is queued
or replayed.

## Roadmap

TypeScript clients and infrastructure generation (the WebSocket API and its
routes in CDK and Terraform) can follow. Channels are served by the Rust
generator only; the other generators report a channel as an unsupported
capability.
