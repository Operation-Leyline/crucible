# Serving MCP from a Crucible service

Expose the service's public operations as Model Context Protocol tools on a URL.
Modeled calls use the same middleware, validation, interceptors, handlers, and exception
translation as other Crucible protocols. MCP is disabled until you enable it.

## Enabling the endpoint

Generate descriptors in the service's build script:

```rust
fn main() {
    crucible_build::model("model").server().mcp().generate();
}
```

For a model dependency, use `crucible_build::model("weather_model").server().mcp()`.
The generated `SERVICE.mcp_tools` carries the descriptors, so runtime wiring
does not pass `MCP_TOOLS` by hand. The module also exports `MCP_TOOLS` for inspection.

Register MCP on the runtime builder. This example uses the Weather service;
substitute your service module and implementation:

```rust
use crucible_server_runtime_rust::{Crucible, mcp::McpConfig};

let service = Crucible::builder(weather::operations(implementation))
    .defaults()
    .mcp(McpConfig::new()
        .tool::<weather::GetCity>()
        .tool::<weather::ListCities>()
        .server_info("Weather", "1.0")
        .allowed_origins(["https://agent.example.com"]))
    .build()?;
```

`Builder::mcp` reads the generated descriptors from its service metadata and
registers MCP before the ordinary wire protocols. Requesting MCP without build
script `.mcp()` requires at least one [MCP-only tool](#mcp-only-tools). The default path
is `/mcp`; `.path("/agents/mcp")` changes it. The same service router and HTTP
hosts serve it. Configure the public endpoint URL in your client or deployment;
MCP never constructs a resource URL from the request's `Host` header.

## Connecting an agent

Configure the service URL in your agent's MCP settings. For Claude Code:

```sh
claude mcp add --transport http weather https://api.example.com/mcp
```

The endpoint supports `initialize`, `notifications/initialized`, `ping`,
`tools/list`, and `tools/call`. Tool names default to the operation names,
including their case. A call takes a JSON object containing the operation's
whole input, including members ordinarily bound to labels, queries, or headers.
Blobs use base64 and timestamps use the generated model's document encoding.

For a paginated operation, pass the output token into the modeled input token
parameter on the next call. Weather's `ListCities` takes `nextToken` and
`maxResults`. Tool discovery returns the whole list; it has no cursor paging.

## Describing a tool

Use bare `@mcp` to mark an operation, or supply any of these named arguments.

```cru
@mcp(
    name: "create_city",
    title: "Create City",
    destructive: false,
    openWorld: false,
    scope: "weather/cities:write",
)
operation CreateCity {
    http POST "/cities"
    input { name: string }
}
```

Clients call `create_city`. The service dispatches `CreateCity` through its usual
middleware and handler. Names must match `[A-Za-z0-9_.-]{1,128}` and be unique
within the service, including operations using their default names.
Only external, single-result operations without `@sender` can carry `@mcp`.

HTTP and stdio discovery include `title` and `annotations.openWorldHint` only
when supplied. Set `openWorld: false` for a tool that interacts only with a
closed domain. Explicit `destructive` overrides the default even on a read.
These hints help agents decide when to ask for confirmation.

## Choosing HTTP tools

In 0.11.0, `McpConfig::new()` and `Default` serve an empty catalog.
The following configuration includes annotated operations and two named
operations, then keeps only reads other than `GetCityPhoto`.

```rust
let config = McpConfig::new()
    .allow_annotated()
    .tool::<weather::GetCity>()
    .allow_operations(["ListCities"])
    .deny_operations(["GetCityPhoto"])
    .filter(|d| d.read_only);
```

Allow rules combine by union. Denials and all filters apply last, regardless
of builder order. Allow and deny lists use modeled operation names, even
when a tool has been renamed. Use `.allow_all_external()` for the 0.10.x
catalog, including future eligible operations. Explicitly allowing an
unknown, internal, sender-signed or streaming operation fails service build.

Use `tool_with` to include an operation and replace individual settings.
Filters see the effective descriptor. The service checks name syntax,
uniqueness and OAuth scope syntax at build time.

```rust
use crucible_server_runtime_rust::mcp::{McpConfig, ToolOverrides};

let config = McpConfig::new().tool_with::<weather::GetCity>(ToolOverrides {
    name: Some("lookup_city"),
    title: Some("Look up a city"),
    required_scope: Some("weather/cities:read"),
    ..Default::default()
});
```

A tool's `scope` is one OAuth scope token. Install an endpoint authenticator
that sets the verified `crucible_auth::Principal` before dispatch. With a
principal, `tools/list` omits tools outside its scopes. Without a principal,
discovery shows the selected tools, but calls to scoped tools still fail.
A missing grant returns HTTP 403 with a Bearer `insufficient_scope` challenge.
With `authorization`, the challenge includes the endpoint scopes followed by
the additional tool scope and the protected-resource metadata URL.

For caller-specific visibility, pass a `ToolAccessPolicy` to
`.tool_access_policy(policy)`. Its async `visible_tools` receives the request
context and one batch of `ToolSummary` values in catalog order. Return one
boolean per tool. Missing decisions hide the corresponding tools. Calls
check the target again in a one-element batch before checking scope.
Hidden and unexposed names both return JSON-RPC `-32602` (`Unknown tool`).
List responses carry `Cache-Control: private, no-store`. Keep operation-level
authorization in place, including checks that depend on arguments.
These HTTP settings leave the local stdio CLI unchanged.

## MCP-only tools

Use `McpConfig::custom_tool` to expose a curated view or combine several service
queries in one call. For example, this tool joins graph metadata and index names
held by the handler. It works alongside selected operations or on a service
without generated MCP descriptors.

```rust
use crucible_server_runtime_rust::{
    async_trait,
    mcp::{CustomTool, CustomToolHandler, McpConfig, ToolCallError, ToolContext},
};
use serde_json::{Value, json};

struct DescribeGraph {
    graph: String,
    indexes: Vec<String>,
}

#[async_trait]
impl CustomToolHandler for DescribeGraph {
    async fn call(&self, _ctx: ToolContext, _args: Value) -> Result<Value, ToolCallError> {
        Ok(json!({"graph": self.graph, "indexes": self.indexes}))
    }
}

let handler = DescribeGraph {
    graph: "cities".into(),
    indexes: vec!["by_name".into()],
};
let describe = CustomTool::new(
    "describe_graph",
    "Return the graph name and its indexes",
    json!({"type": "object", "additionalProperties": false}),
    handler,
)
.title("Describe graph")
.read_only(true)
.idempotent(true)
.open_world(false)
.output_schema(json!({
    "type": "object",
    "required": ["graph", "indexes"],
    "properties": {
        "graph": {"type": "string"},
        "indexes": {"type": "array", "items": {"type": "string"}}
    }
}))
.required_scope("graph/read")
.max_output_bytes(64 * 1024);

let auth = crucible_auth::OpaqueMcpAuthenticator::new(
    "https://api.example.com/mcp",
    verifier,
    ["https://issuer.example.com"],
    ["graph/mcp"],
)?;
let config = McpConfig::new().authorization(auth).custom_tool(describe);
```

Here `verifier` implements [`BearerTokenVerifier`](#opaque-access-tokens).
The authenticator requires `graph/mcp` for the endpoint. Calling `describe_graph`
requires the additional `graph/read` grant. The tool scope check returns HTTP 403
if the principal or grant is missing.

Custom tools use
the same endpoint admission, transport middleware, visibility policy and scope
checks as selected operations. The policy sees `ToolSummary.operation == None`.
The handler can read the verified principal, request ID and deadline through
`ctx.context`. It must enforce resource permissions itself. Operation selection
filters, operation middleware (including `AuthenticatorChain`), interceptors and
modeled permissions do not run for a custom tool. Registration adds no REST,
direct invoke or SDK operation.

At service construction, names must match `[A-Za-z0-9_.-]{1,128}` and be unique
across exposed tools. Both schemas must declare `"type": "object"` and compile
as Draft 2020-12. The output schema is optional. The handler receives validated
JSON and must return a public JSON object. Use `additionalProperties: false` to
reject extra fields. Custom JSON has no modeled audience projection. Read-only
and idempotent hints default to false. The destructive hint defaults to the
inverse of read-only unless set with `.destructive(bool)`. The per-tool byte
limit overrides the endpoint output limit.

`ToolCallError::Tool` publishes both name and message in an error result. Supply
only client-safe strings. `InvalidArguments` returns a generic JSON-RPC -32602.
`Refusal` accepts `FrameworkError::Unauthenticated` or `Forbidden` for HTTP 401
or 403. `Internal` and handler panics return -32603. Keep sensitive data out of
internal causes, which can appear in service logs. `LogRecord::mcp_tool` and
`RequestRecord::mcp_tool` carry the registered name and a `custom` flag.
The default tracing sink emits these as `mcp_tool` and `mcp_custom`. The
`operation` field reports the modeled operation or the placeholder `mcp` for
custom calls, even when a custom tool shares a REST operation’s name.
Custom arguments and results are excluded from payload logging. Internal
JSON-RPC errors count as faults in metrics and failures-only logs even when
the HTTP status is 200.

## Authentication and endpoint admission

Reuse the service's bearer/API-key middleware for tool calls. Configure
`McpConfig::endpoint_guard` to authenticate the endpoint itself: initialization,
discovery, notifications, and ping have no operation, so operation-aware
middleware cannot protect them. The guard runs before transport middleware and
JSON-RPC parsing, after Host and Origin validation. Configured CORS preflights
are handled before the guard.

The hook receives HTTP request parts and returns `EndpointAdmission::Admit` or
`EndpointAdmission::Respond(Response)`. Closures support synchronous guards;
implement `EndpointGuard` and return `Hook::wait(...)` for asynchronous checks.
The current `Context` is available during the hook, so a guard can store the
authenticated principal with `Context::current().set_attribute(principal)`.

```rust
use axum::http::{StatusCode, header, request::Parts};
use axum::response::IntoResponse;
use crucible_server_runtime_rust::endpoint::EndpointAdmission;
use crucible_server_runtime_rust::mcp::McpConfig;

let config = McpConfig::new().allow_annotated()
    .endpoint_guard(|parts: &Parts| {
        // Replace this fixed comparison with your application's verifier.
        if parts.headers.get("authorization").is_some_and(|v| v == "Bearer good") {
            EndpointAdmission::Admit
        } else {
            EndpointAdmission::Respond((StatusCode::UNAUTHORIZED,
                [(header::WWW_AUTHENTICATE, "Bearer")]).into_response())
        }
    });
```

Middleware can respond directly, or return `AuthRefusal::unauthorized(headers)`
or `AuthRefusal::forbidden(headers)` as a framework error. These refusals retain
HTTP 401/403 and `WWW-Authenticate`; MCP never turns them into tool results.
Modeled operation errors produce `isError: true` with their name and message in
a text block. Invalid arguments produce JSON-RPC `-32602`. Internal failures and
outputs that violate the advertised schema produce `-32603` without output data.

### OAuth discovery and access tokens

Install `crucible_auth::McpAuthenticator` through `McpConfig::authorization` to
derive discovery and authenticate every MCP request, including initialization.
The JWT verifiers supply the trusted issuers; the configured resource supplies
the public HTTPS MCP URL. The URL path must match `McpConfig::path` (default
`/mcp`). Neither `Host` nor forwarded headers select a resource or issuer.

Crucible serves unauthenticated GET/HEAD at
`/.well-known/oauth-protected-resource/mcp`, following
[RFC 9728 section 3.1](https://www.rfc-editor.org/rfc/rfc9728.html#section-3.1).
For `/agents/mcp`, the location is
`/.well-known/oauth-protected-resource/agents/mcp`. By default only this
path-suffixed document is registered, so other resources can publish their own
metadata. [MCP clients look at the root last](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization/authorization-server-discovery#protected-resource-metadata-discovery-requirements),
which helps when a proxy drops the challenge header below. If the MCP endpoint
is the only protected resource on its host, call
`McpConfig::root_resource_metadata()` to serve the same document at
`/.well-known/oauth-protected-resource` too. RFC 9728 gives that address to a
resource at the root of the host, so leave it off when there is one.
It contains `resource`, sorted and deduplicated `authorization_servers`,
`scopes_supported` from the sorted, deduplicated union of endpoint and statically exposed tool scopes, and `bearer_methods_supported: ["header"]`.
Metadata is prepared once at construction, without reading raw model traits.

Any origin may read this document and authorization server metadata. MCP clients
send `MCP-Protocol-Version` on discovery, which makes a browser ask first, so
these addresses answer `OPTIONS` with 204 and allow GET, HEAD and that header.
They carry no secrets and ignore credentials. `McpConfig::cors` and its origin
list still govern the MCP endpoint itself.

An unauthenticated request gets HTTP 401 before body parsing, with:

```http
WWW-Authenticate: Bearer scope="weather/mcp", resource_metadata="https://api.example.com/.well-known/oauth-protected-resource/mcp"
```

Invalid tokens get 401 with `error="invalid_token"`; a missing endpoint scope gets 403
with `error="insufficient_scope"`. The endpoint guard checks its own required
scope and stores the verified `Principal` in `Context`.
Provider outages return 503, rather than labeling credentials invalid.
`endpoint_guard` and `authorization` cannot be combined on one MCP endpoint.

This discovery and challenge behavior follows the fetched
[MCP authorization specification, 2026-07-28](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization)
and its [authorization server discovery requirements](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization/authorization-server-discovery),
also present in [2025-11-25](https://modelcontextprotocol.io/specification/2025-11-25/basic/authorization).
The supported JSON-RPC transport versions remain those listed below. For a local issuer, see
[Hosting an OAuth authorization server](#hosting-an-oauth-authorization-server).
For a provider without dynamic registration, see
[Identity providers without dynamic client registration](#identity-providers-without-dynamic-client-registration-cognito). Clients
obtain tokens from the advertised issuer and send them in `Authorization` on
each request. Query tokens are ignored; duplicate credential headers are refused.
JWTs must be access tokens, with an allowed `client_id`, and by default their
`aud` must exactly equal the configured resource URL, as a string or a
one-member array (RFC 7519 allows either for one audience). A token for several
audiences is refused: any of them could replay it here.

### Opaque access tokens

For opaque tokens, implement `crucible_auth::BearerTokenVerifier` with
`#[crucible_server_runtime_rust::async_trait]`. Its async `verify` receives the
token without the Bearer prefix, the configured resource URL and HTTP request
parts. Check the token's issuer, client, expiry and binding to that resource
using your trusted store or introspection service. Return
`AuthenticateResult::Authenticated` with a `TokenKind::Access` principal and
its granted scopes, `Refused` for invalid credentials or `Unavailable` for an
outage. Never log the token.

```rust
use crucible_auth::OpaqueMcpAuthenticator;
use crucible_server_runtime_rust::mcp::McpConfig;

let authorization = OpaqueMcpAuthenticator::new(
    "https://api.example.com/mcp",
    verifier,
    ["https://issuer.example.com"],
    ["weather/mcp"],
)?;
let config = McpConfig::new().allow_annotated().authorization(authorization);
```

This uses the same protected-resource discovery, single Authorization header,
64 KiB token limit and challenges as JWT admission. Every listed
`identifier/scope` must be granted before the principal enters the context.
Use `crucible_server_runtime_rust::mcp::is_mcp_request(&context)` in middleware
to skip an API-only authenticator chain and preserve the MCP principal.
The marker is available during endpoint admission and tool execution. It
identifies the protocol and provides no proof of authentication.

### Hosting an OAuth authorization server

Use `crucible-oauth` to issue opaque tokens for your own service. The native
`server` and `cimd` features are enabled by default. For a transport-independent
core use `default-features = false`. No cloud SDK is required.

In this example `store` implements `OAuthStore` and its optional `CimdStore`
extension. Pass the store and a `DcrRateLimiter` by `Arc`. Implement
`GrantAuthorizer::check_grant` to recheck the subject on every MCP request.
Return `GrantCheck::Deny` for a disabled account (401), `Unavailable` on outage
(503), or `Allow` with an access principal. The verifier intersects the
principal's scopes with those of the access token.

```rust
use std::sync::Arc;
use crucible_auth::OpaqueMcpAuthenticator;
use crucible_oauth::{CimdPolicy, OAuthConfig, OAuthCore, OAuthServer};
use crucible_server_runtime_rust::{Crucible, mcp::McpConfig};

let issuer = "https://api.example.com";
let resource = "https://api.example.com/mcp";
let mut config = OAuthConfig::new(issuer, "https://console.example.com/consent".parse()?);
config.resources.insert(resource.into());
config.scopes = ["weather/mcp".into(), "weather/photos:write".into()].into();
let core = Arc::new(OAuthCore::new(store, config).with_rate_limiter(limiter));
let oauth = OAuthServer::new(core.clone())
    .allowed_hosts(["api.example.com"])
    .allowed_origins(["https://agent.example.com"])
    .cimd(CimdPolicy::allowlist(["https://claude.ai/", "https://chatgpt.com/"])?)
    .enable_dcr();
let auth = OpaqueMcpAuthenticator::new(
    resource, oauth.token_verifier(policy), [issuer], ["weather/mcp"],
)?;
let service = Crucible::builder(weather::operations(implementation))
    .protocol(oauth)
    .defaults()
    .mcp(McpConfig::new().allow_annotated().authorization(auth))
    .build()?;
```

`.mcp(...)` installs the MCP protocol and protected-resource discovery.
Leave `.authorization_server_metadata(...)` unset when the OAuth protocol
owns discovery. Reserve the following paths and mount OAuth before any
catch-all routes. The public issuer determines the endpoint origin.

| Request | Behavior |
|---|---|
| GET or HEAD `/.well-known/oauth-authorization-server` | Public [RFC 8414](https://www.rfc-editor.org/rfc/rfc8414.html#section-3.1) discovery. For issuer `https://api.example.com/tenant` append `/tenant` to this path. |
| POST `/oauth/register` | Optional public-client registration with a JSON object. Defaults limit the name to 128 characters and callbacks to ten. See [what a client can ask for](#what-a-client-can-ask-for). The rate limiter receives the socket peer IP or `unknown` when unavailable, including on Lambda. Apply per-caller limits at a trusted edge behind proxies. |
| GET `/oauth/authorize` | Supply `response_type=code`, client ID, registered redirect URI, resource, scope, S256 challenge and optional state. Only query response mode is supported. Invalid clients and callbacks receive a direct 400. After callback verification, errors such as an invalid or omitted scope redirect with the error, issuer and supplied state. Success redirects to the console with a ten-minute transaction. |
| POST `/oauth/token` | Form-encoded `authorization_code` with client ID and verifier, or `refresh_token`. Store the replacement refresh token before the next use. Reuse revokes the entire family, including live five-minute access tokens. A client that did not register `refresh_token` gets no such token. |
| POST `/oauth/revoke` | Form-encoded `token`, optionally `client_id`. Known and unknown tokens both get 200. Retry a 503 as described in [RFC 7009](https://www.rfc-editor.org/rfc/rfc7009.html#section-2.2.1). |

#### What a client can ask for

The server supports the `authorization_code` and `refresh_token` grants, the
`code` response type and public clients. It accepts any client whose metadata
includes those and ignores the rest, as [RFC 7591](https://www.rfc-editor.org/rfc/rfc7591.html#section-3.2.1)
allows. The registration answer states what was registered.

| Metadata | Behavior |
|---|---|
| `grant_types` | Must include `authorization_code` when present. Other grants, such as `urn:ietf:params:oauth:grant-type:jwt-bearer`, are ignored. When absent it means `authorization_code` alone. |
| `refresh_token` in `grant_types` | Without it the client gets no refresh token, and its grant ends with the access token (`access_ttl`, five minutes by default). The person then signs in again. |
| `response_types` | Must include `code` when present. |
| `token_endpoint_auth_method` | Absent or `none`. Otherwise `token_endpoint_auth_methods_supported` must include `none`, as [ChatGPT's document](https://developers.openai.com/plugins/build/auth#client-registration) does. A client that prefers a shared secret is refused. |
| Unknown fields | Ignored. |

A client record stored before `refresh_allowed` existed keeps its refresh tokens.

#### Native app callbacks

Callbacks can be HTTPS addresses, or HTTP on `localhost`, `127.0.0.1` or `[::1]`
with any port. Some desktop apps instead register a private-use scheme that the
operating system opens. Cursor sends
`cursor://anysphere.cursor-mcp/oauth/callback` when it registers, and one
callback that is not allowed fails the whole registration. List such callbacks
in full:

```rust
use crucible_oauth::redirect::NativeCallbacks;

config.native_callbacks =
    NativeCallbacks::allowlist(["cursor://anysphere.cursor-mcp/oauth/callback"])?;
```

The list is empty by default. It applies to registered clients and to clients
known by a metadata URL. An entry is one exact address, never a scheme or a
host, because these apps use one fixed callback and any app can claim a scheme.
`allowlist` fails on `http`, `https`, `javascript`, `data`, `file` and other
schemes that a browser handles itself, and on fragments, user information,
control characters and backslashes. Removing an entry stops
sign-ins at once, including pending decisions, codes not yet exchanged and
clients that registered it earlier. Grants already issued continue until they
expire or you revoke them. Give the console and the OAuth endpoints the same
configuration.

The operating system does not verify which app receives the code. PKCE stops
another app from redeeming a code it intercepts, but that app can also start a
sign-in of its own. Only the person on the consent page can stop that one:

- Show the page and wait for a decision on every transaction. Never approve one
  automatically because the person approved the same client before.
- Show `pending.redirect_uri` in full, and say that it opens an app on this
  device. In a browser `new URL(callback).origin` is the string `null` for these
  addresses, so do not show or compare the origin.
- Escape the address for its context. Set no link or redirect from the request's
  own query string, only from `redirect_url`.

If the page submits a form and answers with a redirect, its
Content-Security-Policy must permit the scheme:
`form-action 'self' cursor:`. Chromium applies `form-action` to redirects. With
only `'self'`, or with `cursor://anysphere.cursor-mcp`, it blocks the last step
after the decision was already used, and the person must start again. A page that
sends the decision with `fetch` and then calls `location.assign(redirect_url)`
needs no `form-action` entry.

Keep the shared `core` for the authenticated console. Read the single `tx`
query parameter into a string named `tx_id`. Call
`let pending = core.inspect_transaction(&tx_id).await?;` and display
`pending.client_id`, `pending.redirect_uri` and the requested permissions. Treat display names as
untrusted. Bind the decision to the session, guard against CSRF, and derive
the subject and approved scope subset from trusted application state. Call
`core.approve_transaction(&tx_id, approval).await?` or
`core.deny_transaction(&tx_id).await?` once and redirect to the result's
`redirect_url`. It carries the issuer and any state. Suppress caching, referrers
and logging of secrets on the console and at the edge.

All OAuth POST bodies are limited to 16 KiB. Use HTTPS at the public edge.
Host checks require one exact host including any port, ignoring case. Only
listed origins may submit browser POSTs or preflight them with Content-Type.
Configure MCP browser access separately.

Client ID Metadata Documents (CIMD) use canonical HTTPS URLs on exact origins
and path segment prefixes. Choose the narrowest trusted prefix. Paths with
literal or escaped semicolons are rejected because some servers strip path
parameters before normalizing dot segments. The explicit
`CimdPolicy::allow_any_https_host()` option permits arbitrary public domains.
The fetcher validates all DNS answers, [pins the addresses](https://docs.rs/reqwest/0.13.5/reqwest/struct.ClientBuilder.html#method.resolve_to_addrs)
and disables proxies and redirects. It allows two seconds to connect and
three seconds per fetch, and reads up to 16 KiB of JSON. A policy shares
16 fetch slots across cache misses. Requests for the same URL wait for the
first fetch and recheck storage. A slot wait over three seconds returns 503
if the cache is still empty. A system DNS lookup that outlives the deadline
keeps its slot until it finishes and cannot initiate a connection. Cache successful
lookups for the advertised max-age (one hour by default), bounded to five
minutes through 24 hours, and failures for one minute. Cache expiry requires
a fresh document for new authorizations. It does not shorten existing grants.
A change to `native_callbacks` can take a minute to reach a refused document.
Use a policy per long-lived Tokio runtime. Drain requests before shutdown
and avoid sharing a policy across runtimes. Background shutdown can drop
the slot owner while system DNS is still running.
Set deadlines on every `CimdStore` read and write, including retries. A cache
recheck or write can hold a slot outside the three-second fetch deadline.
Restrict outbound traffic and rate-limit lookups at the deployment boundary.

#### DynamoDB single-table reference

Keep one issuer per namespace. One possible partition key is
`<issuer digest>#<kind>#<id>`, with no sort key. Use lowercase SHA-256 hex
digests of raw secrets as supplied by the core. Store only the record, never
the original secret. Use strongly consistent base-table reads in one Region.

| Kind | ID | TTL for cleanup |
|---|---|---|
| CLIENT | DCR client ID | Client expiry |
| CIMD | Digest of the exact client URL | `fresh_until`, including negative entries |
| TX, CODE | Transaction or code digest | Record expiry |
| GRANT | Grant ID | `max_expires_at` |
| AT | Access token digest | Access expiry |
| RT | Refresh token digest | **Grant** expiry, including rotated tokens |

[DynamoDB TTL deletion is asynchronous](https://docs.aws.amazon.com/amazondynamodb/latest/developerguide/TTL.html).
Check `now < expires_at` on use. Keep the refresh idle deadline separate from
its cleanup TTL. Use `attribute_not_exists(pk)` for inserts except replaceable
CIMD entries. For CIMD writes, require an absent or stale item. A positive
result may also replace a negative one. On a condition failure return the
fresh winner so a concurrent timeout cannot discard valid metadata.
Use [transactions](https://docs.aws.amazon.com/amazondynamodb/latest/developerguide/transaction-apis.html)
for the following changes.

1. Delete TX with `expires_at > :now` and put CODE atomically on approval.
   Denial only deletes TX under the same condition. Redeem CODE with
   `DeleteItem(ReturnValues=ALL_OLD)` so even a binding failure burns it.
   A timeout after consumption can leave the client without tokens. Restart
   authorization after an uncertain exchange. Never restore or retry a spent code.
2. Insert GRANT, RT and AT together. RT is present even for a client without
   refresh: the core discards that secret, and GRANT ends with AT. For rotation, update the old RT only if
   active, unexpired and in this family. Advance GRANT only if active,
   unexpired and `current_refresh_hash = :old`. Put both replacements in
   that same transaction.
3. On redemption, check for reuse before idle expiry. For stale RT or a lost
   rotation race, conditionally update GRANT to revoked with reason
   `refresh_token_reuse` while checking the spent RT or changed pointer in
   that transaction. A canceled rotation writes nothing. Re-evaluate
   contention inside the store and report conflict only after revocation
   commits. Fail closed on uncertain results. Never leave revocation to
   the caller. Read-only inspection for explicit revocation skips reuse
   detection.
4. For access verification, resolve the grant ID from AT, then read AT and
   GRANT together with `TransactGetItems`. Require both live, matching records
   and an active grant. Revoke by updating GRANT idempotently, retaining
   the first reason. No scan or fan-out deletion is needed.

The [Weather integration test](../e2e/weather-service/tests/mcp_oauth_server.rs)
runs the same session over HTTP and Lambda with `MemoryOAuthStore`. That
single-process store retains transaction history, including abandoned consent
requests, and is only for tests and local development. Use an expiring store
and rate-limit authorization starts before accepting public traffic.

### Configuring Cognito

Use a Cognito user pool with a domain, permission to create its resource server
and app client, and an MCP client that supports pre-registered OAuth clients.
The following walkthrough uses `https://api.example.com/mcp` as the public MCP
resource and `weather` as this service's unique resource-server identifier.

1. Create a resource server in the user pool, with identifier `weather` and a
   scope named `mcp`. This produces `weather/mcp`; only this service should
   define and accept it.
   See
   [Cognito resource servers and scopes](https://docs.aws.amazon.com/cognito/latest/developerguide/cognito-user-pools-define-resource-servers.html).
2. Create a dedicated app client. Enable authorization code grant and the
   custom scopes it needs, configure the MCP client's exact callback URL, and
   use PKCE with S256. For a public client, create the app client without a
   secret. Pre-register its client ID with the MCP client; Cognito discovery
   does not provide arbitrary dynamic registration for MCP clients.
3. Request `weather/mcp`. Include
   `resource=https://api.example.com/mcp` in the authorization request and the
   token request as required by MCP. Cognito now documents resource binding in
   its [authorization endpoint](https://docs.aws.amazon.com/cognito/latest/developerguide/authorization-endpoint.html);
   a bound [access token](https://docs.aws.amazon.com/cognito/latest/developerguide/amazon-cognito-user-pools-using-the-access-token.html)
   carries that resource in `aud`. Verify the issued token has the expected
   `aud` before using the default policy. Send the access token, not the ID token.
4. Configure the service's verifier with the user pool's issuer and the dedicated
   app-client allowlist. Keep it local to the MCP endpoint:

```rust
use crucible_auth::{IssuerConfig, JwtAuthenticator, McpAuthenticator};
use crucible_server_runtime_rust::{Crucible, mcp::McpConfig};

let verifier = JwtAuthenticator::new(IssuerConfig::cognito_access(
    "us-east-1", "us-east-1_EXAMPLE", vec!["YOUR_MCP_APP_CLIENT_ID".into()],
))?;
let authorization = McpAuthenticator::new(
    "https://api.example.com/mcp", vec![verifier], "weather/mcp",
)?;
let service = Crucible::builder(weather::operations(implementation))
    .defaults()
    .mcp(McpConfig::new().allow_annotated().authorization(authorization))
    .build()?;
```

For pools or token flows without resource binding, explicitly opt into
`authorization.allow_unbound_cognito_tokens()`. This compatibility mode accepts
absent `aud` only with all three substitute controls: access-token verification
on the MCP endpoint, an allowed `client_id`, and the required service-owned
resource-server scope. A present `aud` must still be the MCP URL alone. This mode
is not RFC 8707 audience binding and does not claim full MCP authorization
conformance. Prefer bound tokens where the deployment supports them.

The MCP guard does not install an ordinary API authenticator. Configure the
API's ID-token or other policy independently, and exclude MCP calls from an
ID-only `AuthenticatorChain` so it does not replace or refuse the MCP principal.
Never pass an MCP bearer token to an upstream service. Obtain a separate token
for that upstream; discovery and admission do not implement token passthrough.

## Identity providers without dynamic client registration (Cognito)

The MCP authorization spec makes the client choose how it gets a client id:
pre-registered credentials first, then Client ID Metadata Documents if the
authorization server advertises `client_id_metadata_document_supported`, then
Dynamic Client Registration if it advertises a `registration_endpoint`
([Client Registration](https://modelcontextprotocol.io/specification/draft/basic/authorization/client-registration)).
Cognito supports neither CIMD nor DCR, so each client uses the pre-registered
route. The Cognito metadata adapter adds no registration endpoint because every target client
below accepts a configured client id, and a registration endpoint that returned
one shared Cognito client could not give a client a redirect URI Cognito has not
already registered.

One thing does need code. Claude Code and claude.ai refuse an authorization
server whose metadata does not list `S256` in `code_challenge_methods_supported`,
and Cognito's `openid-configuration` is reported to omit it ([AWS re:Post](https://repost.aws/questions/QUWgnfYNLDS6WIHsXxEDyFdg/missing-code-challenge-methods-supported-field-in-amazon-cognito-openid-connect-configuration),
[claude-code#13275](https://github.com/anthropics/claude-code/issues/13275):
`does not support S256 code challenge method required by MCP specification`).
Check your pool, and skip the next step if it now lists `S256`:

```sh
curl -s https://cognito-idp.REGION.amazonaws.com/POOL_ID/.well-known/openid-configuration \
  | jq .code_challenge_methods_supported
```

### Serving RFC 8414 metadata for Cognito

`AuthorizationServerMetadata` is a static RFC 8414 document the service serves
itself. It names the service as the authorization server, advertises `S256`, and
points `authorization_endpoint`, `token_endpoint` and `revocation_endpoint` at
the Cognito user pool domain. Cognito still authenticates users and issues
tokens; nothing is fetched or proxied at request time.

```rust
use crucible_server_runtime_rust::mcp::{AuthorizationServerMetadata, McpConfig};

// `authorization` is the McpAuthenticator from "Configuring Cognito" above.
let config = McpConfig::new().allow_annotated()
    .authorization(authorization)
    .authorization_server_metadata(
        // The service's public origin, then the user pool domain (host name only).
        AuthorizationServerMetadata::cognito("https://api.example.com", "auth.example.com"),
    );
```

The document is served on `GET` at `/.well-known/oauth-authorization-server`
followed by the issuer's path, if any (`https://api.example.com/tenant` is served
at `/.well-known/oauth-authorization-server/tenant`). It is public: neither
`allowed_origins` nor `endpoint_guard` applies, because clients read it before
they hold a token. Construction fails if a URL is not `https` or the path
collides with the MCP path. Use `AuthorizationServerMetadata::new` for another
provider with the same gap.

When `McpConfig::authorization` derives protected-resource metadata, a configured
metadata issuer replaces the token issuers in its `authorization_servers`, so
clients discover this document instead of Cognito's. Without `authorization`,
publish protected resource metadata that lists this issuer first (Claude uses
only the first entry). Clients validate that the metadata `issuer` equals the URL
they discovered it from and do not compare it with the `iss` of the token
Cognito issues, which the verifier still checks.

### Cognito app client settings and client setup

[Configuring Cognito](#configuring-cognito) creates the resource server, scopes
and verifier. For the app client these clients use, set:

| Setting | Value |
|---|---|
| Application type / client secret | Public client, no secret. Claude treats a blank secret as a public client; Cursor and VS Code accept a client id alone. Use a secret only if you want a confidential client. |
| OAuth grant types | Authorization code grant only. Do not enable implicit or client credentials. |
| OpenID Connect and custom scopes | The service-owned `weather/mcp` scope from "Configuring Cognito"; add `openid` only if clients need it. |
| Allowed callback URLs | Exactly the URLs below. Cognito matches them exactly, requires HTTPS except `http://localhost`, and has no wildcard or port-agnostic match. |

PKCE needs no setting: Cognito accepts `code_challenge_method=S256` only, which is
what these clients send. Resource binding (`resource`, RFC 8707) needs the
Essentials or Plus feature plan.

| Client | Callback URL to register | Pass the client id with |
|---|---|---|
| claude.ai, Claude Desktop, mobile | `https://claude.ai/api/mcp/auth_callback` | Add custom connector, then Advanced settings: use your own OAuth client, client id, secret blank ([Claude connector authentication](https://claude.com/docs/connectors/building/authentication)). |
| Claude Code | `http://localhost:PORT/callback`, one port you choose | `claude mcp add --transport http --client-id CLIENT_ID --callback-port PORT NAME URL` ([Claude Code MCP](https://code.claude.com/docs/en/mcp)). Claude Code 2.1.229 sent `127.0.0.1`, which Cognito rejects over HTTP; use 2.1.231 or later. |
| Cursor | `http://localhost:8787/callback` (desktop), `https://www.cursor.com/agents/mcp/oauth/callback` (web and cloud agents) | `"auth": {"CLIENT_ID": "...", "scopes": ["..."]}` in the server's `mcp.json` entry ([Cursor MCP](https://cursor.com/docs/context/mcp)). |
| VS Code | Not verified; see below | `"oauth": {"clientId": "..."}` in the server's `mcp.json` entry ([VS Code MCP configuration](https://code.visualstudio.com/docs/agents/reference/mcp-configuration)). |

Claude Code and claude.ai first try CIMD, then DCR, and use the id you supply
when you give one; Cognito advertises neither. A client that cannot fix its
callback to a registered URL (random-port loopback) cannot work with Cognito.
VS Code's documentation does not list its redirect URIs, and it may use
`http://127.0.0.1`, which Cognito cannot register; test it against your pool
before promising VS Code support. Claude connections originate from Anthropic's
published address range, so the service and the Cognito domain must be reachable
from it.
`EndpointGuard` and `EndpointAdmission` live in the shared `endpoint` module;
their original MCP re-exports remain available. Use
`crucible_auth::EndpointAuthenticator::new(authenticator, scheme)` to adapt an
existing authenticator for initialization and discovery as well as tool calls.


## Audience and schemas

Descriptors use Crucible's External audience projection. Internal operations are
unavailable through MCP, and internal members are removed from both schemas and
the JSON passed into or returned from tool calls. Servers still retain their
full ordinary API. External projection diagnostics fail descriptor generation;
there is no Internal audience option for MCP. A sender-signed operation
(`@sender`, decision 81) is no tool: a third party calls it and signs the
exact request, which an agent cannot. Server-streaming operations also stay
available through the ordinary API and are omitted from `MCP_TOOLS` because
a tool call returns a single result.

JSON Schema emission is shared with OpenAPI. MCP embeds only reachable
definitions under `$defs` instead of OpenAPI's `components/schemas`. Inputs use
the model's nullability: a member that is neither required nor defaulted
may be omitted or null in the description, while the normal server
validator remains authoritative about whether the handler can receive them. Success returns an
object as `structuredContent` and its serialized JSON as a text content block.
Empty outputs become `{}`. Validators compile once at service construction;
every published output is checked against its `outputSchema`.

Annotations describe `readonly`, `idempotent`, and idempotency tokens.
By default, `destructiveHint` is false for readonly operations and true for writes. Agents should
apply their own confirmation policy for writes. MCP does not generate
idempotency tokens: supply the modeled token when replaying a logical write.

## Transport and limits

The implementation follows MCP's [Streamable HTTP transport](https://modelcontextprotocol.io/specification/2025-11-25/basic/transports)
and [tool contract](https://modelcontextprotocol.io/specification/2025-11-25/server/tools)
with stateless, single-JSON responses. It supports protocol versions
`2025-03-26`, `2025-06-18`, and `2025-11-25`. An absent `MCP-Protocol-Version`
header uses the compatibility version `2025-03-26`; an unsupported header gets
HTTP 400. Initialization negotiates a supported version without storing a
session. Valid notifications return HTTP 202 with an empty body.

Absent Origin is allowed. A present Origin must match `.allowed_origins(...)`
exactly or receives HTTP 403 before parsing. CORS configured for the rest of
the service, including `*`, does not authorize MCP origins. `.allow_any_origin()` is a separate explicit
opt-in. Authentication still applies to requests without Origin.

POST requires `Content-Type: application/json`. GET and DELETE return HTTP 405.

For browser clients opt into preflight on the MCP endpoint:

```rust
use crucible_server_runtime_rust::mcp::{McpConfig, McpCors};

let config = McpConfig::new().allow_annotated()
    .allowed_hosts(["api.example.com", "localhost:8080"])
    .allowed_origins(["https://agent.example.com"])
    .cors(McpCors::new());
```

When configured, `allowed_hosts` requires a single Host matching a listed
`host[:port]` case-insensitively, including the port. Missing, duplicate or
unlisted hosts get 403 before authentication or body parsing. This check and
the Origin policy apply to the MCP path, leaving public discovery unchanged.

With `cors`, a valid OPTIONS preflight from an allowed origin gets 204 before
authentication. It must request POST and may request Content-Type, Authorization
and MCP-Protocol-Version. Add a header with
`McpCors::new().allow_header(HeaderName::from_static("x-extra"))` using
`axum::http::HeaderName`. Browsers may cache the permission for 600 seconds.
After Host and Origin checks pass, responses reflect the matched origin,
vary by Origin and expose WWW-Authenticate and X-Request-Id. This lets clients
read `resource_metadata` on 401 and 403 authentication challenges.
Without `cors`, OPTIONS still passes through the guard and gets 405 if admitted.

JSON-RPC batches return `-32600`. There is no SSE, resumability, session state,
server-to-client request, resource/prompt capability, or asynchronous task API.
Unannotated operation names exceeding 128
characters receive collected `mcp.invalid_tool_name` diagnostics.

`McpConfig::max_request_bytes` limits the entire JSON-RPC envelope to 1 MiB
by default. The smaller of this and the service body limit applies while reading
the request. A smaller `operation_body_limit` still applies to the buffered
envelope once the tool is identified.

`McpConfig::max_output_bytes` defaults to 1 MiB of serialized JSON for a
successful tool result. It applies both to the initial operation JSON (including
internal fields) before parsing and to the External JSON after projection.
The limit excludes the response envelope and the second copy in
`content[0].text`. An oversized
result returns `isError: true` with advice to narrow the query and no result
data. The server records a serialization failure. The operation has already
run, so check the outcome before retrying a write.

`ToolDescriptor` and `ToolRegistry` are reusable independently of HTTP. A later
stdio transport can resolve a tool to its operation, prepare arguments, invoke
the normal service pipeline, and project/validate its output with this API.
This feature does not add a generated CLI subcommand.
