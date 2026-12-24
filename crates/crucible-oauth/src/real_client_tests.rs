//! Sign-in over HTTP for the clients in `tests/fixtures/clients`, whose
//! README names the source of each file.
use crate::{
    Approval, CimdEntry, CimdPolicy, CimdStore, DcrRateLimiter, ManualClock, MemoryOAuthStore,
    OAuthConfig, OAuthCore, OAuthServer, StoreResult, cimd::document, redirect::NativeCallbacks,
};
use crucible_server_runtime_rust::{
    __generated::service_info, Body, Crucible, Operations, ServiceInfo,
};
use http::{HeaderMap, Request};
use serde_json::{Value, json};
use std::sync::Arc;
use url::Url;

const ISSUER: &str = "https://api.example.com";
const RESOURCE: &str = "https://api.example.com/mcp";
const NATIVE: &str = "cursor://anysphere.cursor-mcp/oauth/callback";
const CURSOR_WEB: &str = "https://www.cursor.com/agents/mcp/oauth/callback";
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";

const CLAUDE: &str = include_str!("../tests/fixtures/clients/claude.json");
const CLAUDE_CODE: &str = include_str!("../tests/fixtures/clients/claude-code.json");
const CHATGPT: &str = include_str!("../tests/fixtures/clients/chatgpt.json");
const VSCODE: &str = include_str!("../tests/fixtures/clients/vscode.json");
const CURSOR: &str = include_str!("../tests/fixtures/clients/cursor.json");
const VSCODE_REGISTRATION: &str =
    include_str!("../tests/fixtures/clients/vscode-registration.json");
const CURSOR_REGISTRATION: &str =
    include_str!("../tests/fixtures/clients/cursor-registration.json");

struct Unlimited;
#[async_trait::async_trait]
impl DcrRateLimiter for Unlimited {
    async fn allow(&self, _: &str) -> StoreResult<bool> {
        Ok(true)
    }
}

struct App {
    http: Crucible,
    core: Arc<OAuthCore<MemoryOAuthStore>>,
    store: Arc<MemoryOAuthStore>,
    native: NativeCallbacks,
}

impl App {
    fn new(native: &[&str]) -> Self {
        static SERVICE: ServiceInfo = service_info(
            "test#Example",
            "1",
            Some(&[]),
            &[],
            &[],
            |_| None,
            None,
            None,
            None,
        );
        let native = NativeCallbacks::allowlist(native).unwrap();
        let mut config =
            OAuthConfig::new(ISSUER, "https://console.example/consent".parse().unwrap());
        config.resources.insert(RESOURCE.into());
        config.scopes.insert("weather/mcp".into());
        config.native_callbacks = native.clone();
        let store = Arc::new(MemoryOAuthStore::default());
        let core = Arc::new(
            OAuthCore::new(store.clone(), config)
                .with_clock(Arc::new(ManualClock::new(100)))
                .with_rate_limiter(Arc::new(Unlimited)),
        );
        let policy = CimdPolicy::allowlist([
            "https://claude.ai/",
            "https://chatgpt.com/",
            "https://vscode.dev/",
            "https://cursor.com/",
        ])
        .unwrap();
        let oauth = OAuthServer::new(core.clone()).enable_dcr().cimd(policy);
        let http = Crucible::builder(Operations::builder(&SERVICE).build().unwrap())
            .on_rejection(|_| unreachable!())
            .protocol(oauth)
            .defaults()
            .build()
            .unwrap();
        Self {
            http,
            core,
            store,
            native,
        }
    }

    async fn send(&self, request: http::request::Builder, body: String) -> (u16, HeaderMap, Value) {
        let response = self
            .http
            .handle(request.body(Body::from(body)).unwrap())
            .await;
        let (parts, body) = response.into_parts();
        let bytes = axum::body::to_bytes(body, 64 * 1024).await.unwrap();
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (parts.status.as_u16(), parts.headers, body)
    }

    async fn register(&self, metadata: &str) -> (u16, Value) {
        let request = Request::post("/oauth/register").header("content-type", "application/json");
        let (status, _, body) = self.send(request, metadata.into()).await;
        (status, body)
    }

    /// Read a published document exactly as the fetcher does, minus the network.
    async fn publish(&self, metadata: &str) -> Option<String> {
        let id = value(metadata)["client_id"].as_str().unwrap().to_owned();
        let response = http::Response::builder()
            .header("content-type", "application/json; charset=utf-8")
            .body(metadata.to_owned())
            .unwrap();
        let (client, ttl) = document(response.into(), &id, &self.native).await?;
        let entry = CimdEntry {
            client: Some(client),
            fresh_until: 100 + ttl,
        };
        self.store.put_cimd(&id, 100, entry).await.unwrap();
        Some(id)
    }

    async fn authorize(&self, id: &str, callback: &str) -> (u16, Option<Url>, Value) {
        let mut url = Url::parse("https://api.example.com/oauth/authorize").unwrap();
        url.query_pairs_mut().extend_pairs([
            ("client_id", id),
            ("redirect_uri", callback),
            ("resource", RESOURCE),
            ("scope", "weather/mcp"),
            ("response_type", "code"),
            ("code_challenge_method", "S256"),
            ("code_challenge", CHALLENGE),
            ("state", "a b"),
        ]);
        self.follow(&url).await
    }

    async fn follow(&self, url: &Url) -> (u16, Option<Url>, Value) {
        let path = format!("/oauth/authorize?{}", url.query().unwrap());
        let (status, headers, body) = self.send(Request::get(path), String::new()).await;
        let location = headers
            .get("location")
            .map(|v| v.to_str().unwrap().parse().unwrap());
        (status, location, body)
    }

    async fn token(&self, form: &[(&str, &str)]) -> (u16, Value) {
        let form = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(form)
            .finish();
        let request = Request::post("/oauth/token")
            .header("content-type", "application/x-www-form-urlencoded");
        let (status, _, body) = self.send(request, form).await;
        (status, body)
    }

    /// The whole session: consent, code, tokens, and one refresh.
    async fn sign_in(&self, id: &str, callback: &str) {
        let (status, consent, _) = self.authorize(id, callback).await;
        assert_eq!(status, 302, "{id} {callback}");
        let consent = consent.unwrap();
        assert_eq!(consent.host_str(), Some("console.example"));
        let tx = param(&consent, "tx");
        let pending = self.core.inspect_transaction(&tx).await.unwrap();
        assert_eq!(pending.client_id, id);
        assert_eq!(pending.redirect_uri, callback);
        let approval = Approval {
            subject: "person".into(),
            approved_scopes: pending.scopes,
        };
        let done = self.core.approve_transaction(&tx, approval).await.unwrap();
        let done = done.redirect_url;
        assert_eq!(done.as_str().split_once('?').unwrap().0, callback);
        assert_eq!(param(&done, "state"), "a b");
        assert_eq!(param(&done, "iss"), ISSUER);
        let (status, tokens) = self
            .token(&[
                ("grant_type", "authorization_code"),
                ("client_id", id),
                ("code", &param(&done, "code")),
                ("redirect_uri", callback),
                ("code_verifier", VERIFIER),
                ("resource", RESOURCE),
            ])
            .await;
        assert_eq!(status, 200, "{tokens}");
        let (status, next) = self
            .token(&[
                ("grant_type", "refresh_token"),
                ("client_id", id),
                ("refresh_token", tokens["refresh_token"].as_str().unwrap()),
            ])
            .await;
        assert_eq!(status, 200, "{next}");
        assert!(next["access_token"].is_string() && next["refresh_token"].is_string());
    }
}

fn value(metadata: &str) -> Value {
    serde_json::from_str(metadata).unwrap()
}

fn with(metadata: &str, changes: &[(&str, Value)]) -> String {
    let mut doc = value(metadata);
    for (key, value) in changes {
        doc[key] = value.clone();
    }
    doc.to_string()
}

fn param(url: &Url, key: &str) -> String {
    let mut values = url.query_pairs().filter(|(k, _)| k == key);
    let found = values.next().unwrap().1.into_owned();
    assert!(values.next().is_none());
    found
}

#[tokio::test]
async fn published_documents_sign_in_with_the_default_configuration() {
    let app = App::new(&[]);
    for (metadata, callbacks) in [
        (CLAUDE, &["https://claude.ai/api/mcp/auth_callback"][..]),
        (
            CLAUDE_CODE,
            &[
                "http://localhost:51234/callback",
                "http://127.0.0.1:51234/callback",
            ],
        ),
        (
            CHATGPT,
            &["https://chatgpt.com/connector_platform_oauth_redirect"],
        ),
        (
            VSCODE,
            &["http://127.0.0.1:51234/", "https://vscode.dev/redirect"],
        ),
        (CURSOR, &[CURSOR_WEB, "http://localhost:8787/callback"]),
    ] {
        let id = app.publish(metadata).await.expect("accepted document");
        for callback in callbacks {
            app.sign_in(&id, callback).await;
        }
        let (status, location, body) = app.authorize(&id, "https://evil.example/").await;
        assert_eq!((status, location), (400, None));
        assert_eq!(body, json!({"error":"invalid_redirect_uri"}));
    }
}

#[tokio::test]
async fn cursor_and_vscode_register_and_sign_in_with_each_callback() {
    let app = App::new(&[NATIVE]);
    for metadata in [CURSOR_REGISTRATION, VSCODE_REGISTRATION] {
        let (status, answer) = app.register(metadata).await;
        assert_eq!(status, 201, "{answer}");
        let asked = value(metadata);
        for field in [
            "client_name",
            "redirect_uris",
            "grant_types",
            "response_types",
            "token_endpoint_auth_method",
        ] {
            assert_eq!(answer[field], asked[field], "{field}");
        }
        // Report only what was registered. These were ignored.
        assert!(answer["scope"].is_null() && answer["application_type"].is_null());
        for callback in asked["redirect_uris"].as_array().unwrap() {
            let id = answer["client_id"].as_str().unwrap();
            app.sign_in(id, callback.as_str().unwrap()).await;
        }
    }
    // Without the setting the whole registration is refused, as before.
    assert_eq!(
        App::new(&[]).register(CURSOR_REGISTRATION).await,
        (400, json!({"error":"invalid_redirect_uri"}))
    );
}

#[tokio::test]
async fn a_metadata_document_can_name_a_listed_native_callback_and_nothing_else() {
    let app = App::new(&[NATIVE]);
    let named = with(CURSOR, &[("redirect_uris", json!([NATIVE, CURSOR_WEB]))]);
    let id = app.publish(&named).await.unwrap();
    app.sign_in(&id, NATIVE).await;
    for callback in [
        "cursor://anysphere.cursor-mcp/oauth/other",
        "CURSOR://anysphere.cursor-mcp/oauth/callback",
        "javascript://host/callback",
    ] {
        let (status, location, _) = app.authorize(&id, callback).await;
        assert_eq!((status, location), (400, None), "{callback}");
        let bad = with(CURSOR, &[("redirect_uris", json!([NATIVE, callback]))]);
        assert!(app.publish(&bad).await.is_none(), "{callback}");
    }

    // A cache shared with a differently configured process grants nothing.
    let strict = App::new(&[]);
    assert!(strict.publish(&named).await.is_none());
    let entry = app.store.get_cimd(&id).await.unwrap().unwrap();
    strict.store.put_cimd(&id, 100, entry).await.unwrap();
    let (status, location, body) = strict.authorize(&id, NATIVE).await;
    assert_eq!((status, location), (400, None));
    assert_eq!(body, json!({"error":"invalid_redirect_uri"}));
    strict.sign_in(&id, CURSOR_WEB).await;
}

#[tokio::test]
async fn an_error_after_verification_returns_to_the_native_callback() {
    let app = App::new(&[NATIVE]);
    let (_, answer) = app.register(CURSOR_REGISTRATION).await;
    let mut url = Url::parse("https://api.example.com/oauth/authorize").unwrap();
    url.query_pairs_mut().extend_pairs([
        ("client_id", answer["client_id"].as_str().unwrap()),
        ("redirect_uri", NATIVE),
        ("resource", RESOURCE),
        ("response_type", "code"),
        ("code_challenge_method", "S256"),
        ("code_challenge", CHALLENGE),
        ("state", "x\r\nSet-Cookie: a=b"),
    ]);
    let (status, location, _) = app.follow(&url).await;
    let location = location.unwrap();
    assert_eq!(status, 302);
    // RFC 6749 section 3.3 names the error for an omitted scope.
    assert_eq!(
        location.as_str(),
        "cursor://anysphere.cursor-mcp/oauth/callback?error=invalid_scope\
         &state=x%0D%0ASet-Cookie%3A+a%3Db&iss=https%3A%2F%2Fapi.example.com"
    );
    // Another omission is the request's fault, not the scope's.
    let malformed = url.as_str().replace("&response_type=code", "");
    let (_, location, _) = app.follow(&malformed.parse().unwrap()).await;
    assert_eq!(param(&location.unwrap(), "error"), "invalid_request");
}

#[tokio::test]
async fn registration_ignores_what_it_does_not_support_and_says_what_it_kept() {
    let app = App::new(&[]);
    let base = json!({"redirect_uris":[CURSOR_WEB]}).to_string();
    let jwt = "urn:ietf:params:oauth:grant-type:jwt-bearer";
    for (changes, grants) in [
        (vec![], json!(["authorization_code"])),
        (
            vec![("grant_types", json!(["authorization_code", jwt]))],
            json!(["authorization_code"]),
        ),
        (
            vec![(
                "grant_types",
                json!([jwt, "refresh_token", "authorization_code"]),
            )],
            json!(["authorization_code", "refresh_token"]),
        ),
        (
            vec![
                ("response_types", json!(["code", "none", "code token"])),
                ("scope", json!("unknown other")),
                ("contacts", json!(["a@b.example"])),
                ("client_name#fr", json!("Exemple")),
                ("jwks_uri", json!("https://client.example/keys")),
                ("made_up", json!({"nested":[1, null]})),
            ],
            json!(["authorization_code"]),
        ),
        (
            vec![
                ("token_endpoint_auth_method", json!("private_key_jwt")),
                (
                    "token_endpoint_auth_methods_supported",
                    json!(["private_key_jwt", "none"]),
                ),
            ],
            json!(["authorization_code"]),
        ),
    ] {
        let (status, mut answer) = app.register(&with(&base, &changes)).await;
        assert_eq!(status, 201, "{changes:?} {answer}");
        let id = answer.as_object_mut().unwrap().remove("client_id").unwrap();
        assert_eq!(
            answer,
            json!({
                "client_id_issued_at": 100, "redirect_uris": [CURSOR_WEB], "grant_types": grants,
                "response_types": ["code"], "token_endpoint_auth_method": "none",
            })
        );
        let (status, _, _) = app.authorize(id.as_str().unwrap(), CURSOR_WEB).await;
        assert_eq!(status, 302);
    }
}

#[tokio::test]
async fn unusable_metadata_is_refused_by_registration_and_by_url() {
    let app = App::new(&[]);
    let methods = "token_endpoint_auth_methods_supported";
    let method = "token_endpoint_auth_method";
    for changes in [
        vec![("grant_types", json!([]))],
        vec![("grant_types", json!(["refresh_token"]))],
        vec![("grant_types", json!(["implicit", "password"]))],
        vec![("grant_types", json!(["AUTHORIZATION_CODE"]))],
        vec![("grant_types", json!(["authorization_code "]))],
        vec![("grant_types", json!("authorization_code"))],
        vec![("grant_types", json!(["authorization_code", 1]))],
        vec![("response_types", json!([]))],
        vec![("response_types", json!(["token"]))],
        vec![("response_types", json!(["code token"]))],
        // A client that cannot be public must not become public silently.
        vec![(method, json!("private_key_jwt"))],
        vec![(method, json!("client_secret_basic"))],
        vec![(method, json!("NONE"))],
        vec![(method, Value::Null)],
        vec![(methods, json!([]))],
        vec![(methods, json!(["private_key_jwt"]))],
        vec![(methods, json!(["None"]))],
        vec![(methods, json!("none"))],
        vec![
            (method, json!("client_secret_post")),
            (methods, json!(["none", "client_secret_post"])),
        ],
    ] {
        let metadata = with(CURSOR, &changes);
        assert!(app.publish(&metadata).await.is_none(), "{changes:?}");
        assert_eq!(
            app.register(&metadata).await,
            (400, json!({"error":"invalid_client_metadata"})),
            "{changes:?}"
        );
    }
}
