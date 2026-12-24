# Crucible OAuth

Serve public clients with authorization code, mandatory S256 PKCE, opaque access
tokens and rotating refresh tokens. The hosting application owns login, consent,
storage and live authorization. There is no login UI or signing key to configure.

The default native features are `server` (including `auth`) and `cimd`. Set
`default-features = false` for the transport-independent core, including on
wasm32. Enable just `auth` to use the opaque verifier in a separate resource
server. Compiling the server enables neither dynamic registration nor outbound
metadata requests until you configure them.

## Mount on a service

Here `store` is an `Arc` of your issuer's `OAuthStore` implementing `CimdStore`,
`limiter` is an `Arc` of your `DcrRateLimiter`, and `policy` implements
`GrantAuthorizer`. Use `MemoryOAuthStore::default()` only for local tests.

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

Claude, ChatGPT, VS Code and Cursor publish metadata documents that work with this
setup once their origins are listed: `https://claude.ai/`, `https://chatgpt.com/`,
`https://vscode.dev/` and `https://cursor.com/`. When Cursor registers instead, it
also sends a callback with its own scheme. Allow exactly that address before
creating the core:

```rust
use crucible_oauth::redirect::NativeCallbacks;

config.native_callbacks =
    NativeCallbacks::allowlist(["cursor://anysphere.cursor-mcp/oauth/callback"])?;
```

Read [what the consent page must do](https://github.com/Operation-Leyline/crucible/blob/main/docs/mcp.md#native-app-callbacks)
for such a callback. A client gets a refresh token only if its metadata lists the
`refresh_token` grant. Registrations stored before that rule keep theirs.

Retain `core` for your console. Authenticate the user, read
the single `tx` query parameter into a string named `tx_id`, call
`core.inspect_transaction(&tx_id).await?`, and on every transaction show the client identifier, callback,
resource and scopes. Treat the client name as untrusted text. Bind the decision
to the session and transaction, protect the POST against CSRF and derive the
subject and approved scopes on the server. Call `approve_transaction(&tx_id, approval)`
or `deny_transaction(&tx_id)` and redirect only to the returned `redirect_url`.
Use no-store and no-referrer on the console too. Exclude request bodies,
query strings, authorization headers and redirect locations from logs.

See [MCP setup and DynamoDB storage](https://github.com/Operation-Leyline/crucible/blob/main/docs/mcp.md#hosting-an-oauth-authorization-server)
and the [HTTP and Lambda test](https://github.com/Operation-Leyline/crucible/blob/main/e2e/weather-service/tests/mcp_oauth_server.rs).
