//! Exercise the same public-client session through both production hosts.
use axum::http::request::Parts;
use crucible_auth::{OpaqueMcpAuthenticator, Principal, TokenKind};
use crucible_oauth::{
    AccessTokenRecord, Approval, CimdEntry, CimdPolicy, CimdStore, ClientKind, ClientRecord,
    DcrRateLimiter, GrantAuthorizer, GrantCheck, GrantRecord, ManualClock, MemoryOAuthStore,
    OAuthConfig, OAuthCore, OAuthServer, StoreResult, redirect::NativeCallbacks,
};
use crucible_server_runtime_rust::{
    Crucible, RequestMeta, async_trait, host,
    mcp::{CustomTool, CustomToolHandler, McpConfig, ToolCallError, ToolContext},
};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use url::Url;
use weather_service::{CityStore, MemoryCities, NewCity};

const ISSUER: &str = "https://api.example.com";
const RESOURCE: &str = "https://api.example.com/mcp";
const CLIENT_URL: &str = "https://client.example/metadata";
const CALLBACK: &str = "https://client.example/callback";
const NATIVE: &str = "example-app://sign-in/callback";
const ORIGIN: &str = "https://client.example";
const FORM: &str = "application/x-www-form-urlencoded";
const JSON: &str = "application/json";
const METADATA: &str = "/.well-known/oauth-authorization-server";
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";

struct Policy(Arc<AtomicBool>);
#[async_trait]
impl GrantAuthorizer for Policy {
    async fn check_grant(
        &self,
        grant: &GrantRecord,
        access: &AccessTokenRecord,
        _: &Parts,
    ) -> GrantCheck {
        if self.0.load(Ordering::SeqCst) {
            return GrantCheck::Deny;
        }
        GrantCheck::Allow(
            Principal::new(&grant.subject, ISSUER, TokenKind::Access)
                .with_scopes(access.scopes.clone()),
        )
    }
}

struct TwoRegistrations(AtomicUsize);
#[async_trait]
impl DcrRateLimiter for TwoRegistrations {
    async fn allow(&self, key: &str) -> StoreResult<bool> {
        assert!(matches!(key, "127.0.0.1" | "unknown"));
        Ok(self.0.fetch_add(1, Ordering::SeqCst) < 2)
    }
}

struct Who;
#[async_trait]
impl CustomToolHandler for Who {
    async fn call(&self, ctx: ToolContext, _: Value) -> Result<Value, ToolCallError> {
        Ok(json!({"subject":ctx.context.attribute::<Principal>().unwrap().subject}))
    }
}

enum Host {
    Http(reqwest::Client, String),
    Lambda(Crucible),
}

impl Host {
    async fn send(
        &self,
        method: &str,
        path: &str,
        mut headers: Value,
        body: &str,
        status: u16,
    ) -> Value {
        if headers.get("host").is_none() {
            headers["host"] = json!("API.example.com");
        }
        let response: Value = match self {
            Self::Http(client, base) => {
                let mut req = client.request(method.parse().unwrap(), format!("{base}{path}"));
                for (name, value) in headers.as_object().unwrap() {
                    req = req.header(name, value.as_str().unwrap());
                }
                let res = req.body(body.to_owned()).send().await.unwrap();
                let headers: serde_json::Map<_, _> = res
                    .headers()
                    .iter()
                    .map(|(k, v)| (k.to_string(), json!(v.to_str().unwrap())))
                    .collect();
                json!({"statusCode":res.status().as_u16(),"headers":headers,"body":res.text().await.unwrap()})
            }
            Self::Lambda(service) => {
                let (path, query) = path.split_once('?').unwrap_or((path, ""));
                let event = json!({"version":"2.0","routeKey":"$default","rawPath":path,"rawQueryString":query,
                    "requestContext":{"stage":"$default","requestId":"oauth","http":{"method":method,"path":path,"protocol":"HTTP/1.1","sourceIp":"192.0.2.1"}},
                    "headers":headers,"isBase64Encoded":false,"body":body});
                let res = host::lambda_event_json_with(
                    service,
                    &event.to_string(),
                    RequestMeta::default(),
                )
                .await
                .unwrap();
                serde_json::from_str(res.get()).unwrap()
            }
        };
        assert_eq!(
            response["statusCode"], status,
            "{method} {path}: {response}"
        );
        if path.starts_with("/oauth/") {
            assert_eq!(response["headers"]["cache-control"], "no-store");
            assert_eq!(response["headers"]["pragma"], "no-cache");
            if status == 400 {
                assert!(response["headers"]["location"].is_null())
            }
        }
        response
    }
    async fn get(&self, path: &str, status: u16) -> Value {
        self.send("GET", path, json!({}), "", status).await
    }
    async fn post(&self, path: &str, media: &str, body: &str, status: u16) -> Value {
        let res = self
            .send(
                "POST",
                path,
                json!({"content-type":media,"origin":ORIGIN}),
                body,
                status,
            )
            .await;
        assert_eq!(res["headers"]["access-control-allow-origin"], ORIGIN);
        payload(&res)
    }
    async fn rpc(&self, token: &str, method: &str, params: Value, status: u16) -> Value {
        let message = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params});
        let res = self
            .send(
                "POST",
                "/mcp",
                json!({"content-type":JSON,"authorization":format!("Bearer {token}")}),
                &message.to_string(),
                status,
            )
            .await;
        if status == 401 {
            return Value::Null;
        }
        payload(&res)["result"].clone()
    }
}

fn payload(res: &Value) -> Value {
    match res["body"].as_str() {
        None | Some("") => Value::Null,
        Some(body) => serde_json::from_str(body).unwrap(),
    }
}

fn authorization(id: &str, callback: &str) -> String {
    let mut url = Url::parse("https://api.example.com/oauth/authorize").unwrap();
    url.query_pairs_mut().extend_pairs([
        ("client_id", id),
        ("redirect_uri", callback),
        ("resource", RESOURCE),
        ("scope", "weather/mcp weather/photos:write"),
        ("response_type", "code"),
        ("code_challenge_method", "S256"),
        (
            "code_challenge",
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM",
        ),
        ("state", "one & two"),
    ]);
    format!("/oauth/authorize?{}", url.query().unwrap())
}

fn param(url: &Url, key: &str) -> String {
    url.query_pairs()
        .find(|(k, _)| k == key)
        .unwrap()
        .1
        .into_owned()
}

async fn exercise(
    host: Host,
    core: Arc<OAuthCore<MemoryOAuthStore>>,
    disabled: Arc<AtomicBool>,
    city: &str,
) {
    let resource = payload(
        &host
            .get("/.well-known/oauth-protected-resource/mcp", 200)
            .await,
    );
    let root = host.get("/.well-known/oauth-protected-resource", 200).await;
    assert_eq!(payload(&root), resource);
    for path in [
        "/.well-known/oauth-protected-resource",
        "/.well-known/oauth-protected-resource/mcp",
        METADATA,
    ] {
        // Any origin may read discovery, unlike the endpoints below.
        let headers = json!({
            "origin":"https://unlisted.example","access-control-request-method":"GET",
            "access-control-request-headers":"mcp-protocol-version"
        });
        let preflight = host.send("OPTIONS", path, headers, "", 204).await;
        for (name, value) in [
            ("access-control-allow-origin", "*"),
            ("access-control-allow-methods", "GET, HEAD"),
            ("access-control-allow-headers", "MCP-Protocol-Version"),
        ] {
            assert_eq!(preflight["headers"][name], value, "{path} {name}");
        }
        assert!(preflight["headers"]["access-control-allow-credentials"].is_null());
        let refused = host.send("POST", path, json!({}), "", 405).await;
        assert_eq!(refused["headers"]["allow"], "GET, HEAD, OPTIONS");
    }
    assert_eq!(resource["authorization_servers"], json!([ISSUER]));
    assert_eq!(resource["resource"], RESOURCE);
    let discovery = host.get(METADATA, 200).await;
    assert_eq!(
        discovery["headers"]["cache-control"],
        "public, max-age=3600"
    );
    assert_eq!(discovery["headers"]["access-control-allow-origin"], "*");
    assert_eq!(discovery["headers"]["content-type"], JSON);
    let meta = payload(&discovery);
    assert_eq!(meta["issuer"], ISSUER);
    assert_eq!(meta["response_modes_supported"], json!(["query"]));
    assert_eq!(
        meta["scopes_supported"],
        json!(["weather/mcp", "weather/photos:write"])
    );
    assert_eq!(
        meta["registration_endpoint"],
        format!("{ISSUER}/oauth/register")
    );
    assert_eq!(
        meta["token_endpoint_auth_methods_supported"],
        json!(["none"])
    );
    assert_eq!(meta["code_challenge_methods_supported"], json!(["S256"]));
    assert_eq!(meta["authorization_response_iss_parameter_supported"], true);
    assert_eq!(meta["client_id_metadata_document_supported"], true);
    assert_eq!(
        meta["revocation_endpoint_auth_methods_supported"],
        json!(["none"])
    );
    let head = host.send("HEAD", METADATA, json!({}), "", 200).await;
    assert!(payload(&head).is_null());
    assert_eq!(
        head["headers"]["content-length"],
        discovery["body"].as_str().unwrap().len().to_string()
    );
    for (method, headers) in [("PUT", "Content-Type"), ("POST", "Content-Type, X-Example")] {
        host.send(
            "OPTIONS",
            "/oauth/token",
            json!({
                "origin":ORIGIN,"access-control-request-method":method,
                "access-control-request-headers":headers
            }),
            "",
            403,
        )
        .await;
    }

    for (path, media) in [
        ("/oauth/register", JSON),
        ("/oauth/token", FORM),
        ("/oauth/revoke", FORM),
    ] {
        let res = host.send("OPTIONS",path,json!({"origin":ORIGIN,"access-control-request-method":"POST","access-control-request-headers":"Content-Type"}),"",204).await;
        assert_eq!(res["headers"]["access-control-allow-origin"], ORIGIN);
        assert_eq!(
            res["headers"]["access-control-allow-methods"],
            "POST, OPTIONS"
        );
        host.send(
            "POST",
            path,
            json!({"host":"api.example.com:443"}),
            "bad",
            403,
        )
        .await;
        host.send(
            "POST",
            path,
            json!({"origin":"https://other.example"}),
            "bad",
            403,
        )
        .await;
        let wrong = host.post(path, "text/plain", "bad", 415).await;
        assert!(wrong["error_description"].as_str().unwrap().contains(media));
        let oversized = format!(
            "token=unknown&grant_type=password&pad={}",
            "x".repeat(16385)
        );
        assert_eq!(
            host.post(path, media, &oversized, 400).await["error"],
            "invalid_request"
        );
    }
    for (path, form) in [
        (
            "/oauth/token",
            "grant_type=refresh_token&grant%5ftype=password",
        ),
        ("/oauth/revoke", "token=a&token=b"),
        ("/oauth/revoke", "token=a&extra=%FF"),
    ] {
        assert_eq!(
            host.post(path, FORM, form, 400).await,
            json!({"error":"invalid_request"})
        );
    }
    assert_eq!(
        host.post("/oauth/token", FORM, "grant_type=password", 400)
            .await,
        json!({"error":"unsupported_grant_type"})
    );
    let registration = json!({
        "redirect_uris":[CALLBACK],"token_endpoint_auth_method":"none",
        "grant_types":["authorization_code","refresh_token","urn:ietf:params:oauth:grant-type:jwt-bearer"]
    })
    .to_string();
    let invalid = json!({"redirect_uris":[CALLBACK],"token_endpoint_auth_method":null});
    host.post("/oauth/register", JSON, &invalid.to_string(), 400)
        .await;
    let client = host.post("/oauth/register", JSON, &registration, 201).await;
    assert_eq!(
        client["grant_types"],
        json!(["authorization_code", "refresh_token"])
    );
    let native = json!({
        "redirect_uris":[CALLBACK, NATIVE],"client_name":"Example client",
        "grant_types":["authorization_code"]
    });
    let native = host
        .post("/oauth/register", JSON, &native.to_string(), 201)
        .await;
    assert_eq!(native["client_name"], "Example client");
    assert_eq!(native["grant_types"], json!(["authorization_code"]));
    host.post("/oauth/register", JSON, &registration, 429).await;
    assert!(client.get("client_name").is_none());
    let id = client["client_id"].as_str().unwrap();
    assert!(id.starts_with("dcr_"));
    let path = authorization(id, CALLBACK);
    for bad in [
        authorization("dcr_unknown", CALLBACK),
        authorization("https://other.example/id", CALLBACK),
        authorization(id, "https://other.example/callback"),
        format!("{path}&state=second"),
        format!("{path}&state="),
        path.replace("response_type=code&", "")
            .replace("one+%26+two", &"x".repeat(1025)),
    ] {
        host.get(&bad, 400).await;
    }
    let invalid_scope = path.replace("weather%2Fmcp", "forbidden");
    for (request, expected) in [
        (invalid_scope, "invalid_scope"),
        (path.replace("response_type=code&", ""), "invalid_request"),
        (format!("{path}&response_mode=fragment"), "invalid_request"),
    ] {
        let invalid = host.get(&request, 302).await;
        let callback = Url::parse(invalid["headers"]["location"].as_str().unwrap()).unwrap();
        assert_eq!(callback.as_str().split_once('?').unwrap().0, CALLBACK);
        assert_eq!(param(&callback, "error"), expected);
        assert_eq!(param(&callback, "state"), "one & two");
        assert_eq!(param(&callback, "iss"), ISSUER);
        assert_eq!(invalid["headers"]["referrer-policy"], "no-referrer");
        host.get(&request.replace("client.example", "evil.example"), 400)
            .await;
    }

    native_session(&host, &core, native["client_id"].as_str().unwrap()).await;

    // Cache freshness controls lookup only. Consent retains its full lifetime.
    let cached = host.get(&authorization(CLIENT_URL, CALLBACK), 302).await;
    let consent = Url::parse(cached["headers"]["location"].as_str().unwrap()).unwrap();
    let cached_tx = param(&consent, "tx");
    let pending = core.inspect_transaction(&cached_tx).await.unwrap();
    assert_eq!(pending.client_id, CLIENT_URL);
    assert_eq!(pending.expires_at, 700);
    let denied = core.deny_transaction(&cached_tx).await.unwrap();
    assert_eq!(param(&denied.redirect_url, "error"), "access_denied");

    let exchange = approved_form(&host, &core, &path, id).await;
    for auth in ["client_secret", "client_assertion"] {
        let invalid = format!("{exchange}&{auth}=secret");
        assert_eq!(
            host.post("/oauth/token", FORM, &invalid, 400).await,
            json!({"error":"invalid_client"})
        );
    }
    for (auth, fields) in [
        (
            json!({"authorization":"Basic dGVzdA==","content-type":FORM}),
            "client_secret=s",
        ),
        (
            json!({"authorization":"Basic dGVzdA==","content-type":FORM}),
            "client_assertion=a",
        ),
        (
            json!({"content-type":FORM}),
            "client_secret=s&client_assertion=a",
        ),
    ] {
        let response = host
            .send(
                "POST",
                "/oauth/token",
                auth,
                &format!("{exchange}&{fields}"),
                400,
            )
            .await;
        assert_eq!(payload(&response), json!({"error":"invalid_request"}));
        assert!(response["headers"]["www-authenticate"].is_null());
    }
    for scheme in ["Basic", "Bearer"] {
        let denied = host
            .send(
                "POST",
                "/oauth/token",
                json!({"authorization":format!("{scheme} dGVzdA=="),"content-type":FORM}),
                &exchange,
                401,
            )
            .await;
        assert_eq!(payload(&denied), json!({"error":"invalid_client"}));
        assert_eq!(
            denied["headers"]["www-authenticate"],
            format!(r#"{scheme} realm="oauth""#)
        );
    }
    let malformed = host
        .send(
            "POST",
            "/oauth/token",
            json!({"authorization":"malformed","content-type":FORM}),
            &exchange,
            400,
        )
        .await;
    assert_eq!(payload(&malformed), json!({"error":"invalid_request"}));
    assert!(malformed["headers"]["www-authenticate"].is_null());
    let first = host.post("/oauth/token", FORM, &exchange, 200).await;
    assert_eq!(first["expires_in"], 300);
    let token = first["access_token"].as_str().unwrap();
    let list = host.rpc(token, "tools/list", json!({}), 200).await;
    for (name, args) in [
        ("put_city_photo", json!({"cityId":city,"photo":"YWJj"})),
        ("who", json!({})),
    ] {
        assert!(
            list["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["name"] == name)
        );
        let result = host
            .rpc(
                token,
                "tools/call",
                json!({"name":name,"arguments":args}),
                200,
            )
            .await;
        assert_eq!(result["isError"], false, "{result}");
        if name == "who" {
            assert_eq!(result["structuredContent"]["subject"], "service-account")
        }
    }
    disabled.store(true, Ordering::SeqCst);
    host.rpc(token, "tools/list", json!({}), 401).await;
    disabled.store(false, Ordering::SeqCst);
    let refresh = format!(
        "grant_type=refresh_token&client_id={id}&refresh_token={}",
        first["refresh_token"].as_str().unwrap()
    );
    let duplicate = format!("{refresh}&scope=&scope=weather/mcp");
    assert_eq!(
        host.post("/oauth/token", FORM, &duplicate, 400).await,
        json!({"error":"invalid_request"})
    );
    let next = host
        .post(
            "/oauth/token",
            FORM,
            &format!("{refresh}&scope=&resource"),
            200,
        )
        .await;
    assert_eq!(next["scope"], first["scope"]);
    assert_ne!(next["refresh_token"], first["refresh_token"]);
    let active = next["access_token"].as_str().unwrap();
    host.rpc(active, "tools/list", json!({}), 200).await;
    assert_eq!(
        host.post("/oauth/token", FORM, &refresh, 400).await,
        json!({"error":"invalid_grant"})
    );
    for bearer in [token, active] {
        host.rpc(bearer, "tools/list", json!({}), 401).await;
    }
    for value in [active, "unknown"] {
        host.post("/oauth/revoke", FORM, &format!("token={value}"), 200)
            .await;
    }
    let exchange = approved_form(&host, &core, &format!("{path}&response_mode=query"), id).await;
    let live = host.post("/oauth/token", FORM, &exchange, 200).await;
    let access = live["access_token"].as_str().unwrap();
    for (client_id, status) in [("dcr_other", 200), (id, 401)] {
        let form = format!("token={access}&client_id={client_id}");
        host.post("/oauth/revoke", FORM, &form, 200).await;
        host.rpc(access, "tools/list", json!({}), status).await;
    }
}

/// A native callback reaches the app through the consent page, and a client
/// registered for codes alone gets no refresh token.
async fn native_session(host: &Host, core: &OAuthCore<MemoryOAuthStore>, id: &str) {
    let path = authorization(id, NATIVE);
    let exchange = approved_form(host, core, &path, id).await;
    let changed = exchange.replace("app://sign-in/callback", "app://sign-in/other");
    assert_ne!(changed, exchange);
    for form in [&changed, &exchange] {
        assert_eq!(
            host.post("/oauth/token", FORM, form, 400).await,
            json!({"error":"invalid_grant"})
        );
    }
    let exchange = approved_form(host, core, &path, id).await;
    let tokens = host.post("/oauth/token", FORM, &exchange, 200).await;
    assert!(tokens.get("refresh_token").is_none());
    let token = tokens["access_token"].as_str().unwrap();
    host.rpc(token, "tools/list", json!({}), 200).await;
    let refused = host
        .get(&path.replace("weather%2Fmcp", "forbidden"), 302)
        .await;
    let location = refused["headers"]["location"].as_str().unwrap();
    assert!(
        location.starts_with(&format!("{NATIVE}?error=invalid_scope&state=")),
        "{location}"
    );
    for other in [
        "example-app://sign-in/other",
        "EXAMPLE-APP://sign-in/callback",
    ] {
        host.get(&authorization(id, other), 400).await;
    }
}

async fn approved_form(
    host: &Host,
    core: &OAuthCore<MemoryOAuthStore>,
    path: &str,
    id: &str,
) -> String {
    let res = host.get(path, 302).await;
    assert_eq!(res["headers"]["referrer-policy"], "no-referrer");
    let location = Url::parse(res["headers"]["location"].as_str().unwrap()).unwrap();
    assert_eq!(
        location.origin().ascii_serialization(),
        "https://console.example"
    );
    let tx = param(&location, "tx");
    assert!(tx.starts_with("otx_"));
    let inspected = core.inspect_transaction(&tx).await.unwrap();
    assert_eq!(inspected.client_id, id);
    let decision = core
        .approve_transaction(
            &tx,
            Approval {
                subject: "service-account".into(),
                approved_scopes: inspected.scopes,
            },
        )
        .await
        .unwrap();
    assert_eq!(param(&decision.redirect_url, "iss"), ISSUER);
    assert_eq!(param(&decision.redirect_url, "state"), "one & two");
    let callback = inspected.redirect_uri;
    assert_eq!(
        decision.redirect_url.as_str().split_once('?').unwrap().0,
        callback
    );
    let code = param(&decision.redirect_url, "code");
    format!(
        "grant_type=authorization_code&client_id={id}&code={code}&code_verifier={VERIFIER}&redirect_uri={callback}&resource={RESOURCE}"
    )
}

async fn run(lambda: bool) {
    let mut config = OAuthConfig::new(ISSUER, "https://console.example/consent".parse().unwrap());
    config.resources.insert(RESOURCE.into());
    config.scopes = ["weather/mcp".into(), "weather/photos:write".into()].into();
    config.native_callbacks = NativeCallbacks::allowlist([NATIVE]).unwrap();
    let store = Arc::new(MemoryOAuthStore::default());
    store
        .put_cimd(
            CLIENT_URL,
            100,
            CimdEntry {
                client: Some(ClientRecord {
                    client_id: CLIENT_URL.into(),
                    kind: ClientKind::Cimd,
                    client_name: None,
                    redirect_uris: vec![CALLBACK.into()],
                    refresh_allowed: true,
                    expires_at: u64::MAX,
                }),
                fresh_until: 400,
            },
        )
        .await
        .unwrap();
    let core = Arc::new(
        OAuthCore::new(store, config)
            .with_clock(Arc::new(ManualClock::new(100)))
            .with_rate_limiter(Arc::new(TwoRegistrations(AtomicUsize::new(0)))),
    );
    let disabled = Arc::new(AtomicBool::new(false));
    let oauth = OAuthServer::new(core.clone())
        .enable_dcr()
        .cimd(CimdPolicy::allowlist(["https://client.example/"]).unwrap())
        .allowed_hosts(["api.example.com"])
        .allowed_origins([ORIGIN]);
    let auth = OpaqueMcpAuthenticator::new(
        RESOURCE,
        oauth.token_verifier(Policy(disabled.clone())),
        [ISSUER],
        ["weather/mcp"],
    )
    .unwrap();
    let cities = Arc::new(MemoryCities::default());
    let city = cities
        .create(
            NewCity {
                name: "Lisbon".into(),
                population: 100,
            },
            None,
        )
        .await
        .unwrap();
    let service = weather_service::builder(cities)
        .protocol(oauth)
        .mcp(
            McpConfig::new()
                .allow_annotated()
                .authorization(auth)
                .root_resource_metadata()
                .custom_tool(CustomTool::new(
                    "who",
                    "Current subject",
                    json!({"type":"object"}),
                    Who,
                )),
        )
        .build()
        .unwrap();
    if lambda {
        return exercise(Host::Lambda(service), core, disabled, &city.id).await;
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(host::http_on_until(service, listener, async {
        stopped.await.unwrap()
    }));
    drop(crucible_client_runtime_rust::Config::new(base.clone()));
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    exercise(Host::Http(client, base), core, disabled, &city.id).await;
    stop.send(()).unwrap();
    server.await.unwrap().unwrap();
}

#[tokio::test]
async fn http_public_client() {
    run(false).await
}
#[tokio::test]
async fn lambda_public_client() {
    run(true).await
}

#[tokio::test]
async fn admission_caps_the_stream_before_transport_middleware_reads() {
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use crucible_server_runtime_rust::{Hook, Job, Middleware};
    use futures_util::{StreamExt, stream};

    struct ReadBody;
    impl Middleware for ReadBody {
        fn before<'a>(
            &'a self,
            job: &'a mut Job,
        ) -> Hook<'a, crucible_server_runtime_rust::Result<()>> {
            Hook::wait(job.read_body())
        }
    }
    let core = OAuthCore::new(
        Arc::new(MemoryOAuthStore::default()),
        OAuthConfig::new(ISSUER, "https://console.example/consent".parse().unwrap()),
    );
    let app = weather_service::builder(Arc::new(MemoryCities::default()))
        .protocol(OAuthServer::new(Arc::new(core)))
        .middleware(ReadBody)
        .build()
        .unwrap();
    let chunks = stream::iter([Ok::<_, std::io::Error>(vec![b'x'; 16 * 1024 + 1])])
        .chain(stream::once(async { panic!("read past the OAuth limit") }));
    let req = Request::post("/oauth/token")
        .header("content-type", FORM)
        .body(Body::from_stream(chunks))
        .unwrap();
    let response = app.handle(req).await;
    assert_eq!(response.status(), 400);
    let bytes = to_bytes(response.into_body(), 1024).await.unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).unwrap(),
        json!({"error":"invalid_request"})
    );
}

#[tokio::test]
async fn middleware_client_errors_keep_their_status_in_the_oauth_envelope() {
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use crucible_server_runtime_rust::{FrameworkError, raw_before_fn};
    let core = OAuthCore::new(
        Arc::new(MemoryOAuthStore::default()),
        OAuthConfig::new(ISSUER, "https://console.example/consent".parse().unwrap()),
    );
    let core = Arc::new(core);
    for (err, status) in [
        (FrameworkError::UnknownOperation, 404),
        (FrameworkError::Unauthenticated, 401),
        (
            FrameworkError::MethodNotAllowed {
                allowed: vec!["GET", "HEAD"],
            },
            405,
        ),
    ] {
        let app = weather_service::builder(Arc::new(MemoryCities::default()))
            .protocol(OAuthServer::new(core.clone()))
            .middleware(raw_before_fn(move |_| Err(err.clone().into())))
            .build()
            .unwrap();
        let req = Request::post("/oauth/token")
            .header("content-type", FORM)
            .body(Body::from("grant_type=refresh_token&refresh_token=unknown"))
            .unwrap();
        let response = app.handle(req).await;
        assert_eq!(response.status(), status);
        if status == 401 {
            assert_eq!(response.headers()["www-authenticate"], "Bearer");
        }
        if status == 405 {
            assert_eq!(response.headers()["allow"], "GET, HEAD");
        }
        let bytes = to_bytes(response.into_body(), 1024).await.unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap(),
            json!({"error":"invalid_request"})
        );
    }
}

#[tokio::test]
async fn raw_authorization_query_has_an_independent_byte_limit() {
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    let mut config = OAuthConfig::new(ISSUER, "https://console.example/consent".parse().unwrap());
    config.resources.insert(RESOURCE.into());
    config.scopes = ["weather/mcp".into(), "weather/photos:write".into()].into();
    let core = Arc::new(OAuthCore::new(
        Arc::new(MemoryOAuthStore::default()),
        config,
    ));
    let client = core
        .register_dcr(
            crucible_oauth::DcrRegistrationRequest {
                redirect_uris: vec![CALLBACK.into()],
                ..Default::default()
            },
            "test",
        )
        .await
        .unwrap();
    let app = weather_service::builder(Arc::new(MemoryCities::default()))
        .protocol(OAuthServer::new(core))
        .build()
        .unwrap();
    let prefix = format!("{}&pad=", authorization(&client.client_id, CALLBACK));
    let len = prefix.split_once('?').unwrap().1.len();
    for (size, status) in [(16384, 302), (16385, 400)] {
        let path = format!("{prefix}{}", "x".repeat(size - len));
        let response = app
            .handle(Request::get(path).body(Body::empty()).unwrap())
            .await;
        assert_eq!(response.status(), status);
        if status == 400 {
            assert!(!response.headers().contains_key("location"));
            let bytes = to_bytes(response.into_body(), 1024).await.unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&bytes).unwrap(),
                json!({"error":"invalid_request"})
            );
        }
    }
}
