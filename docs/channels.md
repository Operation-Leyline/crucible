# Channels

A channel models a WebSocket connection that carries typed JSON messages in
both directions. The compiler checks channel declarations and publishes them
in `describe.json` and the OpenAPI extension `x-crucible-channels`. Channel
hosting and generated clients are planned for phase 2.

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

The host will run authentication, permissions and connect middleware once,
before accepting the connection. Refused connections never open. Message
handlers receive the connection's principal. Put any message-specific checks
in the service contract.

## Validation, limits and delivery

Generated validators will check the modeled union and payload constraints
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

## Host and client roadmap

Phase 2 targets an axum WebSocket upgrade on the `http` host and API Gateway
WebSocket events on the `lambda` host. The `$connect`, `$default`, and
`$disconnect` routes will call the same typed handlers as the HTTP host.
A typed sender will let the service push to a connection ID from outside a
handler. On Lambda it will use the API Gateway Management API and treat
`GoneException` as a closed connection.
The service owns the connection records it needs for external pushes.

The Rust client will connect with credentials, expose a typed message
stream and sender, and reconnect with backoff and keepalive. TypeScript and
infrastructure generation can follow.
