//! Grant types and native callbacks of the clients that sign in.
use super::*;
use crucible_oauth::{AuthCodeRecord, redirect::NativeCallbacks};

const NATIVE: &str = "cursor://anysphere.cursor-mcp/oauth/callback";
const WEB: &str = "https://www.cursor.com/agents/mcp/oauth/callback";

fn native() -> NativeCallbacks {
    NativeCallbacks::allowlist([NATIVE]).unwrap()
}

fn grants(values: &[&str]) -> Option<Vec<String>> {
    Some(values.iter().map(|s| s.to_string()).collect())
}

/// The same store and clock, with Cursor's callback listed.
fn listed(f: &Fixture) -> OAuthCore<MemoryOAuthStore> {
    let mut cfg = config();
    cfg.native_callbacks = native();
    OAuthCore::new(f.store.clone(), cfg).with_clock(f.clock.clone())
}

async fn client(
    f: &Fixture,
    core: &OAuthCore<MemoryOAuthStore>,
    grant_types: Option<Vec<String>>,
    callbacks: &[&str],
) -> (ClientRecord, Vec<&'static str>) {
    let answer = core
        .register_dcr(
            DcrRegistrationRequest {
                redirect_uris: callbacks.iter().map(|s| s.to_string()).collect(),
                grant_types,
                ..Default::default()
            },
            "key",
        )
        .await
        .unwrap();
    assert_eq!(answer.redirect_uris, callbacks);
    let record = f
        .store
        .get_client(&answer.client_id, f.clock.now())
        .await
        .unwrap()
        .unwrap();
    (record, answer.grant_types)
}

fn request(f: &Fixture, client: &ClientRecord, callback: &str) -> AuthorizeRequest {
    AuthorizeRequest {
        client_id: client.client_id.clone(),
        redirect_uri: callback.into(),
        ..f.request()
    }
}

/// Sign in as a person would, and return the exchange for the granted code.
async fn sign_in(
    f: &Fixture,
    core: &OAuthCore<MemoryOAuthStore>,
    client: &ClientRecord,
    callback: &str,
) -> (Url, TokenRequest) {
    let start = core
        .authorize_start(client, request(f, client, callback))
        .await
        .unwrap();
    // The browser goes to the consent page, never straight to the app.
    assert_eq!(start.redirect_url.host_str(), Some("console.example"));
    let tx = core.inspect_transaction(&start.tx_id).await.unwrap();
    assert_eq!(tx.redirect_uri, callback);
    assert_eq!(tx.refresh_allowed, client.refresh_allowed);
    let redirect = core
        .approve_transaction(&start.tx_id, approval(&[READ]))
        .await
        .unwrap()
        .redirect_url;
    let exchange = TokenRequest::AuthorizationCode {
        code: param(&redirect, "code"),
        client_id: client.client_id.clone(),
        redirect_uri: Some(callback.into()),
        code_verifier: VERIFIER.into(),
        resource: Some(RESOURCE.into()),
    };
    (redirect, exchange)
}

#[test]
fn registration_states_the_supported_subset_and_only_refresh_clients_get_the_token() {
    block_on(async {
        let f = Fixture::new().await;
        let both = vec!["authorization_code", "refresh_token"];
        let code = vec!["authorization_code"];
        for (asked, registered) in [
            (
                grants(&[
                    "authorization_code",
                    "refresh_token",
                    "urn:ietf:params:oauth:grant-type:jwt-bearer",
                ]),
                both.clone(),
            ),
            (grants(&["refresh_token", "authorization_code"]), both),
            (grants(&["authorization_code"]), code.clone()),
            (grants(&["authorization_code", "password"]), code.clone()),
            (
                grants(&["authorization_code", "Refresh_Token"]),
                code.clone(),
            ),
            // RFC 7591 section 2 defines the meaning of an omitted list.
            (None, code),
        ] {
            let refresh_allowed = registered.len() == 2;
            let (client, answer) = client(&f, &f.core, asked, &[WEB]).await;
            assert_eq!(answer, registered);
            assert_eq!(client.refresh_allowed, refresh_allowed);
            let (_, exchange) = sign_in(&f, &f.core, &client, WEB).await;
            let tokens = f.core.exchange_code(exchange).await.unwrap();
            assert!(f.live(&tokens).await);
            assert_eq!(tokens.expires_in, 300);
            assert_eq!(tokens.refresh_token.is_some(), refresh_allowed);
        }
    })
}

#[test]
fn a_code_only_client_cannot_refresh_and_its_grant_ends_with_the_access_token() {
    block_on(async {
        let f = Fixture::new().await;
        let (client, _) = client(&f, &f.core, grants(&["authorization_code"]), &[WEB]).await;
        let (_, exchange) = sign_in(&f, &f.core, &client, WEB).await;
        let tokens = f.core.exchange_code(exchange).await.unwrap();
        let grant = f
            .store
            .access_token_grant(&sha256_hex(&tokens.access_token))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(grant.max_expires_at, f.clock.now() + config().access_ttl);

        // Neither its own access token, an invented token nor the token of
        // another client is accepted for the grant it did not register.
        let other = f.tokens().await;
        let invented = format!("ort_{}", "A".repeat(43));
        for token in [
            tokens.access_token.as_str(),
            &invented,
            refresh_token(&other),
        ] {
            let attempt = TokenRequest::RefreshToken {
                refresh_token: token.into(),
                client_id: Some(client.client_id.clone()),
                scope: None,
                resource: None,
            };
            assert_eq!(
                f.core.refresh_token(attempt).await.unwrap_err(),
                OAuthError::InvalidGrant
            );
        }
        assert!(f.live(&other).await);
        f.clock.advance(config().access_ttl);
        assert!(!f.live(&tokens).await);
        assert!(!grant.active(f.clock.now()));
    })
}

/// Load a record as an earlier version wrote it.
fn earlier<T: serde::Serialize + serde::de::DeserializeOwned>(record: &T) -> T {
    let mut value = serde_json::to_value(record).unwrap();
    // Start from `false`, so only the default can turn it on.
    assert_eq!(
        value.as_object_mut().unwrap().remove("refresh_allowed"),
        Some(false.into())
    );
    serde_json::from_value(value).unwrap()
}

#[test]
fn records_stored_before_the_field_existed_keep_their_refresh_tokens() {
    block_on(async {
        for stage in ["client", "transaction", "code"] {
            let f = Fixture::new().await;
            let (mut client, _) = client(&f, &f.core, None, &[WEB]).await;
            // The upgrade happens at this stage: later records come from `new`.
            let store = Arc::new(MemoryOAuthStore::default());
            let new = OAuthCore::new(store.clone(), config()).with_clock(f.clock.clone());
            if stage == "client" {
                store.put_client(earlier(&client)).await.unwrap();
                client = store
                    .get_client(&client.client_id, f.clock.now())
                    .await
                    .unwrap()
                    .unwrap();
            }
            let start = if stage == "client" { &new } else { &f.core }
                .authorize_start(&client, request(&f, &client, WEB))
                .await
                .unwrap();
            if stage != "client" {
                let tx = f.core.inspect_transaction(&start.tx_id).await.unwrap();
                let tx = if stage == "transaction" {
                    earlier(&tx)
                } else {
                    tx
                };
                store.put_transaction(tx).await.unwrap();
            }
            let decided = if stage == "code" { &f.core } else { &new }
                .approve_transaction(&start.tx_id, approval(&[READ]))
                .await
                .unwrap();
            let code = param(&decided.redirect_url, "code");
            if stage == "code" {
                let record: AuthCodeRecord = f
                    .store
                    .consume_auth_code(&sha256_hex(&code))
                    .await
                    .unwrap()
                    .unwrap();
                assert!(
                    store
                        .consume_transaction_and_put_code(
                            &sha256_hex(&start.tx_id),
                            f.clock.now(),
                            earlier(&record),
                        )
                        .await
                        .unwrap()
                );
            }
            let tokens = new
                .exchange_code(TokenRequest::AuthorizationCode {
                    code,
                    client_id: client.client_id,
                    redirect_uri: None,
                    code_verifier: VERIFIER.into(),
                    resource: None,
                })
                .await
                .unwrap();
            new.refresh_token(refresh(&tokens)).await.expect(stage);
        }
    })
}

#[test]
fn configuration_refuses_schemes_a_browser_handles_and_partial_addresses() {
    for good in [
        NATIVE,
        "com.example.app:/oauth2redirect",
        "com.example.app:/oauth2redirect/provider?tenant=one",
        "example-app://callback",
    ] {
        let list = NativeCallbacks::allowlist([good]).unwrap();
        assert!(list.permits(good) && list.matches(good, good), "{good}");
        // The generic rule still knows nothing about custom schemes.
        assert!(validate_redirect_uri(good).is_none());
    }
    for bad in [
        "",
        // No address: a bare scheme would hand codes to any path or host.
        "cursor",
        "cursor:",
        "cursor:/",
        "cursor://",
        "cursor:///",
        "cursor:callback",
        "cursor:*",
        // Refused whatever the shape, including forms with an authority.
        "javascript:alert(1)",
        "javascript://anysphere.cursor-mcp/%0aalert(1)",
        "javascript:/callback",
        "JavaScript://host/callback",
        "data:text/html,hi",
        "data://text/html/callback",
        "vbscript://host/callback",
        "blob:https://example.com/id",
        "blob://host/callback",
        "about:blank",
        "about://host/callback",
        "file:///etc/passwd",
        "file://host/callback",
        "filesystem://host/callback",
        "view-source://host/callback",
        "intent://host/callback",
        "ftp://host/callback",
        "ws://host/callback",
        "wss://host/callback",
        "chrome://settings/",
        "chrome-extension://abcdefghijklmnop/callback",
        "moz-extension://abcdefghijklmnop/callback",
        "safari-web-extension://abcdefghijklmnop/callback",
        "devtools://devtools/callback",
        "microsoft-edge://example.com/",
        // Websites and extensions can claim these prefixes.
        "web+app://host/callback",
        "ext+app://host/callback",
        // HTTP and HTTPS have their own rule, which no entry can relax.
        "http://example.com/callback",
        "http://192.168.1.1/callback",
        "http://localhost:8787/callback",
        "https://example.com/callback",
        "https://localhost/callback",
        // Fragments, user information, control characters, backslashes.
        "cursor://anysphere.cursor-mcp/oauth/callback#",
        "cursor://anysphere.cursor-mcp/oauth/callback#x",
        "cursor://user@anysphere.cursor-mcp/oauth/callback",
        "cursor://user:pass@anysphere.cursor-mcp/oauth/callback",
        "cursor://anysphere.cursor-mcp\\oauth\\callback",
        "cursor://anysphere.cursor-mcp/oauth/call\nback",
        "cursor://anysphere.cursor-mcp/oauth/call\tback",
        "cursor://anysphere.cursor-mcp/oauth/callback\0",
        "cursor://anysphere.cursor-mcp/oauth/callback\u{7f}",
        " cursor://anysphere.cursor-mcp/oauth/callback",
        "cursor://anysphere.cursor-mcp/oauth/callback ",
        "cursor ://anysphere.cursor-mcp/oauth/callback",
        // Forms that would not survive parsing, or would break a page.
        "CURSOR://anysphere.cursor-mcp/oauth/callback",
        "cursor://anysphere.cursor-mcp/oauth/../callback",
        "cursor://anysphere.cursor-mcp/oauth/%2e%2e/callback",
        "cursor://anysphere.cursor-mcp/%zz",
        "cursor://anysphere.cursor-mcp/\"onclick",
        "cursor://anysphere.cursor-mcp/'onclick",
        "cursor://anysphere.cursor-mcp/<b>",
        "cursor://anysphere.cursor-mcp/callback|x",
        "cursor://anysphere.cursor-mcp/callbäck",
        // Response parameters belong to the server.
        "cursor://anysphere.cursor-mcp/oauth/callback?code=x",
        "cursor://anysphere.cursor-mcp/oauth/callback?%73tate=x",
        &format!("cursor://host/{}", "a".repeat(512)),
    ] {
        assert!(NativeCallbacks::allowlist([bad]).is_err(), "{bad:?}");
        // One bad entry fails the whole configuration.
        assert!(NativeCallbacks::allowlist([NATIVE, bad]).is_err());
        assert!(!native().matches(bad, bad) || validate_redirect_uri(bad).is_some());
    }
}

/// Spellings a client could try once the exact callback is listed.
const LOOKALIKES: &[&str] = &[
    "cursor:",
    "cursor://",
    "cursor://anysphere.cursor-mcp",
    "cursor://anysphere.cursor-mcp/",
    "cursor://anysphere.cursor-mcp/oauth/callback/",
    "cursor://anysphere.cursor-mcp/oauth/callback?",
    "cursor://anysphere.cursor-mcp/oauth/callback?x=1",
    "cursor://anysphere.cursor-mcp/oauth/callback#",
    "cursor://anysphere.cursor-mcp/oauth/callback2",
    "cursor://anysphere.cursor-mcp/oauth/Callback",
    "cursor://anysphere.cursor-mcp/oauth/%63allback",
    "cursor://anysphere.cursor-mcp/oauth%2Fcallback",
    "cursor://anysphere.cursor-mcp//oauth/callback",
    "cursor://anysphere.cursor-mcp/x/../oauth/callback",
    "cursor://anysphere.cursor-mcp:8787/oauth/callback",
    "cursor://anysphere.cursor-mcp.evil/oauth/callback",
    "cursor://evil.anysphere.cursor-mcp/oauth/callback",
    "cursor://anysphere-cursor-mcp/oauth/callback",
    "cursor://Anysphere.cursor-mcp/oauth/callback",
    "cursor://anysphere%2ecursor-mcp/oauth/callback",
    "cursor://\u{430}nysphere.cursor-mcp/oauth/callback",
    "cursor://user@anysphere.cursor-mcp/oauth/callback",
    "cursor:/anysphere.cursor-mcp/oauth/callback",
    "cursor:///anysphere.cursor-mcp/oauth/callback",
    "CURSOR://anysphere.cursor-mcp/oauth/callback",
    "Cursor://anysphere.cursor-mcp/oauth/callback",
    "cursors://anysphere.cursor-mcp/oauth/callback",
    "xcursor://anysphere.cursor-mcp/oauth/callback",
    " cursor://anysphere.cursor-mcp/oauth/callback",
    "cursor://anysphere.cursor-mcp/oauth/callback ",
    "cursor://anysphere.cursor-mcp/oauth/callback\n",
    "\tcursor://anysphere.cursor-mcp/oauth/callback",
    "cur\nsor://anysphere.cursor-mcp/oauth/callback",
    "http://anysphere.cursor-mcp/oauth/callback",
    "vscode://anysphere.cursor-mcp/oauth/callback",
    "javascript://anysphere.cursor-mcp/oauth/callback",
];

#[test]
fn only_the_listed_callback_can_be_registered_and_only_by_configuration() {
    block_on(async {
        let f = Fixture::new().await;
        let core = listed(&f);
        let register = async |core: &OAuthCore<_>, uris: &[&str]| {
            core.register_dcr(
                DcrRegistrationRequest {
                    redirect_uris: uris.iter().map(|s| s.to_string()).collect(),
                    ..Default::default()
                },
                "key",
            )
            .await
        };
        register(&core, &[NATIVE, WEB, "http://localhost:8787/callback"])
            .await
            .unwrap();
        // The default configuration lists nothing.
        for uris in [&[NATIVE][..], &[WEB, NATIVE]] {
            assert_eq!(
                register(&f.core, uris).await.unwrap_err(),
                OAuthError::InvalidRedirectUri
            );
        }
        for bad in LOOKALIKES {
            for uris in [&[*bad][..], &[NATIVE, *bad]] {
                assert_eq!(
                    register(&core, uris).await.unwrap_err(),
                    OAuthError::InvalidRedirectUri,
                    "{bad:?}"
                );
            }
        }
    })
}

#[test]
fn a_native_callback_needs_its_own_registration_exact_spelling_and_a_live_entry() {
    block_on(async {
        let f = Fixture::new().await;
        let core = listed(&f);
        let (app, _) = client(&f, &core, None, &[NATIVE]).await;
        let (web, _) = client(&f, &core, None, &[WEB]).await;
        for bad in LOOKALIKES {
            assert_eq!(
                core.authorize_start(&app, request(&f, &app, bad))
                    .await
                    .unwrap_err(),
                OAuthError::InvalidRedirectUri,
                "{bad:?}"
            );
        }
        // Listing a callback for the service does not lend it to clients
        // that never registered it, nor lets the app use theirs.
        for (client, callback) in [(&web, NATIVE), (&app, WEB)] {
            assert_eq!(
                core.authorize_start(client, request(&f, client, callback))
                    .await
                    .unwrap_err(),
                OAuthError::InvalidRedirectUri
            );
        }
        // A stored registration stops working once the entry is removed, and
        // a stored value that was never allowed is not trusted either.
        assert_eq!(
            f.core
                .authorize_start(&app, request(&f, &app, NATIVE))
                .await
                .unwrap_err(),
            OAuthError::InvalidRedirectUri
        );
        // So do a decision and a code that were pending at that moment.
        for approve in [true, false] {
            let start = core
                .authorize_start(&app, request(&f, &app, NATIVE))
                .await
                .unwrap();
            let decision = if approve {
                f.core
                    .approve_transaction(&start.tx_id, approval(&[READ]))
                    .await
            } else {
                f.core.deny_transaction(&start.tx_id).await
            };
            assert_eq!(decision.unwrap_err(), OAuthError::InvalidRedirectUri);
        }
        let (_, exchange) = sign_in(&f, &core, &app, NATIVE).await;
        for core in [&f.core, &core] {
            assert_eq!(
                core.exchange_code(exchange.clone()).await.unwrap_err(),
                OAuthError::InvalidGrant
            );
        }
        let mut forged = app.clone();
        forged.redirect_uris = vec!["javascript://host/callback".into()];
        assert_eq!(
            core.authorize_start(&forged, request(&f, &forged, "javascript://host/callback"))
                .await
                .unwrap_err(),
            OAuthError::InvalidRedirectUri
        );
    })
}

#[test]
fn a_native_callback_still_requires_s256_and_consent_every_time() {
    block_on(async {
        let f = Fixture::new().await;
        let core = listed(&f);
        let (app, _) = client(&f, &core, None, &[NATIVE]).await;
        for (method, challenge) in [("plain", CHALLENGE), ("", CHALLENGE), ("S256", "")] {
            let bad = AuthorizeRequest {
                code_challenge_method: method.into(),
                code_challenge: challenge.into(),
                ..request(&f, &app, NATIVE)
            };
            assert_eq!(
                core.authorize_start(&app, bad).await.unwrap_err(),
                OAuthError::InvalidRequest
            );
        }
        // An approval is never remembered for the next request.
        let mut transactions = BTreeSet::new();
        for _ in 0..2 {
            let (redirect, exchange) = sign_in(&f, &core, &app, NATIVE).await;
            assert_eq!(redirect.as_str().split_once('?').unwrap().0, NATIVE);
            assert_eq!(param(&redirect, "state"), STATE);
            assert_eq!(param(&redirect, "iss"), ISSUER);
            core.exchange_code(exchange).await.unwrap();
            let again = core
                .authorize_start(&app, request(&f, &app, NATIVE))
                .await
                .unwrap();
            assert!(again.redirect_url.query_pairs().all(|(k, _)| k == "tx"));
            assert!(transactions.insert(again.tx_id));
        }
        // State cannot leave its parameter, so the address stays intact.
        let hostile = "x&code=fake#\r\nLocation: https://evil.example/\"><script>";
        let start = core
            .authorize_start(
                &app,
                AuthorizeRequest {
                    state: Some(hostile.into()),
                    ..request(&f, &app, NATIVE)
                },
            )
            .await
            .unwrap();
        let denied = core.deny_transaction(&start.tx_id).await.unwrap();
        let denied = denied.redirect_url;
        assert_eq!(param(&denied, "state"), hostile);
        assert_eq!(param(&denied, "error"), "access_denied");
        assert!(denied.fragment().is_none());
        assert!(
            denied
                .as_str()
                .bytes()
                .all(|b| b.is_ascii_graphic() && !b"\"'<>\\".contains(&b))
        );
    })
}

#[test]
fn a_changed_native_callback_or_client_at_the_token_endpoint_burns_the_code() {
    block_on(async {
        let f = Fixture::new().await;
        let core = listed(&f);
        let (app, _) = client(&f, &core, None, &[NATIVE, WEB]).await;
        let (other, _) = client(&f, &core, None, &[NATIVE]).await;
        for changed in LOOKALIKES.iter().copied().chain([WEB, ""]) {
            let (_, valid) = sign_in(&f, &core, &app, NATIVE).await;
            let mut bad = valid.clone();
            let TokenRequest::AuthorizationCode { redirect_uri, .. } = &mut bad else {
                unreachable!()
            };
            *redirect_uri = Some(changed.into());
            for attempt in [bad, valid] {
                assert_eq!(
                    core.exchange_code(attempt).await.unwrap_err(),
                    OAuthError::InvalidGrant,
                    "{changed:?}"
                );
            }
        }
        // Another app that receives the code has neither the client nor the
        // verifier it is bound to.
        for (id, verifier) in [
            (&other.client_id, VERIFIER),
            (&app.client_id, CHALLENGE),
            (&app.client_id, ""),
        ] {
            let (_, mut stolen) = sign_in(&f, &core, &app, NATIVE).await;
            let TokenRequest::AuthorizationCode {
                client_id,
                code_verifier,
                redirect_uri,
                ..
            } = &mut stolen
            else {
                unreachable!()
            };
            *client_id = id.clone();
            *code_verifier = verifier.into();
            *redirect_uri = None;
            assert_eq!(
                core.exchange_code(stolen).await.unwrap_err(),
                OAuthError::InvalidGrant
            );
        }
    })
}
