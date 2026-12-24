use async_trait::async_trait;
use crucible_oauth::{
    Approval, AuthorizeRequest, AuthorizeStart, ClientRecord, Clock, DcrRateLimiter,
    DcrRegistrationRequest, GrantStatus, ManualClock, MemoryOAuthStore, OAuthConfig, OAuthCore,
    OAuthError, OAuthStore, RefreshLookup, RefreshTokenStatus, RotateOutcome, StoreResult,
    TokenRequest, TokenResponse,
    crypto::sha256_hex,
    redirect::{matches_redirect_uri, validate_redirect_uri},
};
use futures_executor::block_on;
use std::{
    collections::BTreeSet,
    sync::{
        Arc, Barrier,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use url::Url;

// RFC 7636 Appendix B, independent of the implementation under test.
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
const ISSUER: &str = "https://issuer.example";
const RESOURCE: &str = "https://api.example/mcp";
const CALLBACK: &str = "http://127.0.0.1:4242/callback?k=v";
const READ: &str = "api/read";
const WRITE: &str = "api/write";
const STATE: &str = "a&code=fake +%?#";

fn config() -> OAuthConfig {
    let mut config = OAuthConfig::new(ISSUER, "https://console.example/approve".parse().unwrap());
    config.resources.insert(RESOURCE.into());
    config.scopes = scopes(&[READ, WRITE]);
    config.dcr.client_ttl = config.grant_ttl + 600;
    config
}

fn scopes(values: &[&str]) -> BTreeSet<String> {
    values.iter().map(|s| s.to_string()).collect()
}

fn registration() -> DcrRegistrationRequest {
    DcrRegistrationRequest {
        client_name: Some("example".into()),
        redirect_uris: vec!["http://127.0.0.1/callback?k=v".into()],
        grant_types: Some(vec!["authorization_code".into(), "refresh_token".into()]),
        ..Default::default()
    }
}

fn param(url: &Url, key: &str) -> String {
    let mut values = url.query_pairs().filter(|(k, _)| k == key);
    let result = values.next().unwrap().1.into_owned();
    assert!(values.next().is_none());
    result
}

fn approval(values: &[&str]) -> Approval {
    Approval {
        subject: "user".into(),
        approved_scopes: scopes(values),
    }
}

fn refresh_token(tokens: &TokenResponse) -> &str {
    tokens.refresh_token.as_deref().unwrap()
}

fn refresh(tokens: &TokenResponse) -> TokenRequest {
    TokenRequest::RefreshToken {
        refresh_token: refresh_token(tokens).into(),
        client_id: None,
        resource: None,
        scope: None,
    }
}

struct Fixture {
    core: OAuthCore<MemoryOAuthStore>,
    store: Arc<MemoryOAuthStore>,
    clock: Arc<ManualClock>,
    client: ClientRecord,
}
impl Fixture {
    async fn new() -> Self {
        let store = Arc::new(MemoryOAuthStore::default());
        let clock = Arc::new(ManualClock::new(100));
        let core = OAuthCore::new(store.clone(), config()).with_clock(clock.clone());
        let result = core.register_dcr(registration(), "key").await.unwrap();
        assert!(result.client_id.starts_with("dcr_"));
        assert_eq!(result.client_id.len(), 26);
        let client = store
            .get_client(&result.client_id, clock.now())
            .await
            .unwrap()
            .unwrap();
        Self {
            core,
            store,
            clock,
            client,
        }
    }
    fn request(&self) -> AuthorizeRequest {
        AuthorizeRequest {
            client_id: self.client.client_id.clone(),
            response_type: "code".into(),
            redirect_uri: CALLBACK.into(),
            code_challenge_method: "S256".into(),
            code_challenge: CHALLENGE.into(),
            resource: RESOURCE.into(),
            scope: format!("{READ} {WRITE}"),
            state: Some(STATE.into()),
        }
    }
    async fn start(&self) -> AuthorizeStart {
        let result = self
            .core
            .authorize_start(&self.client, self.request())
            .await
            .unwrap();
        assert_eq!(param(&result.redirect_url, "tx"), result.tx_id);
        assert!(result.tx_id.starts_with("otx_"));
        result
    }
    async fn code(&self, values: &[&str]) -> TokenRequest {
        let start = self.start().await;
        let redirect = self
            .core
            .approve_transaction(&start.tx_id, approval(values))
            .await
            .unwrap()
            .redirect_url;
        assert_eq!(param(&redirect, "state"), STATE);
        assert_eq!(param(&redirect, "iss"), ISSUER);
        assert_eq!(param(&redirect, "k"), "v");
        assert_eq!(redirect.port(), Some(4242));
        let code = param(&redirect, "code");
        assert!(code.starts_with("oac_"));
        TokenRequest::AuthorizationCode {
            code,
            client_id: self.client.client_id.clone(),
            redirect_uri: Some(CALLBACK.into()),
            code_verifier: VERIFIER.into(),
            resource: Some(RESOURCE.into()),
        }
    }
    async fn tokens(&self) -> TokenResponse {
        self.core
            .exchange_code(self.code(&[READ, WRITE]).await)
            .await
            .unwrap()
    }
    async fn live(&self, t: &TokenResponse) -> bool {
        self.store
            .lookup_active_access_token(&sha256_hex(&t.access_token), self.clock.now())
            .await
            .unwrap()
            .is_some()
    }
}

#[test]
fn redirect_validation_and_registration_matching() {
    for bad in [
        "",
        "//evil.example/",
        "javascript:alert(1)",
        "https://a@b/",
        "https://@b/",
        "https://example.com/cb#",
        "https://example.com/cb#frag",
        "https://example.com\\evil/",
        "https://example.com/c b",
        "https://example.com/\n",
        "https://EXAMPLE.COM/",
        "https://example.com:443/",
        "https://bad..example/",
        "https://-bad.example/",
        "https://example.com/%zz",
        "https://example.com/a/../b",
        "http://example.com/",
        "http://0.0.0.0:8080/",
        "http://[::]:8080/",
        "http://127.0.0.2:8080/",
        "http://127.1/",
        "http://2130706433/",
        "http://localhost.evil/",
        "https://127.0.0.1/",
        "https://[::1]/",
        "https://localhost/",
        "https://[::ffff:7f00:1]/",
        "https://example.com/?%63ode=stolen",
        "https://example.com/?iss=evil",
        &format!("https://example.com/{}", "a".repeat(512)),
    ] {
        assert!(validate_redirect_uri(bad).is_none(), "{bad:?}");
    }
    for host in ["localhost", "127.0.0.1", "[::1]"] {
        assert!(matches_redirect_uri(
            &format!("http://{host}/cb"),
            &format!("http://{host}:54321/cb")
        ));
    }
    for other in [
        "http://localhost:4242/callback?k=v",
        "http://127.0.0.1:4242/callback?k=x",
        "http://127.0.0.1/other?k=v",
    ] {
        assert!(!matches_redirect_uri(CALLBACK, other));
    }
    let https = "https://good.example/cb";
    assert!(matches_redirect_uri(https, https));
    for other in [
        "https://good.example.evil/cb",
        "https://good.example:8080/cb",
        "https://good.example/cb?next=evil",
        "https://good.example/CB",
    ] {
        assert!(!matches_redirect_uri(https, other));
    }
}

#[test]
fn authorize_checks_every_binding_and_requires_s256() {
    block_on(async {
        let f = Fixture::new().await;
        for (bad, expected) in [
            (
                AuthorizeRequest {
                    code_challenge_method: "plain".into(),
                    ..f.request()
                },
                OAuthError::InvalidRequest,
            ),
            (
                AuthorizeRequest {
                    code_challenge_method: String::new(),
                    ..f.request()
                },
                OAuthError::InvalidRequest,
            ),
            (
                AuthorizeRequest {
                    code_challenge: String::new(),
                    ..f.request()
                },
                OAuthError::InvalidRequest,
            ),
            (
                AuthorizeRequest {
                    code_challenge: "!".repeat(43),
                    ..f.request()
                },
                OAuthError::InvalidRequest,
            ),
            (
                AuthorizeRequest {
                    code_challenge: format!("{CHALLENGE}="),
                    ..f.request()
                },
                OAuthError::InvalidRequest,
            ),
            (
                AuthorizeRequest {
                    state: Some("é".repeat(513)),
                    ..f.request()
                },
                OAuthError::InvalidRequest,
            ),
            (
                AuthorizeRequest {
                    scope: "api/admin".into(),
                    ..f.request()
                },
                OAuthError::InvalidScope,
            ),
            (
                AuthorizeRequest {
                    scope: "".into(),
                    ..f.request()
                },
                OAuthError::InvalidScope,
            ),
            (
                AuthorizeRequest {
                    resource: "other".into(),
                    ..f.request()
                },
                OAuthError::InvalidTarget,
            ),
            (
                AuthorizeRequest {
                    response_type: "token".into(),
                    ..f.request()
                },
                OAuthError::UnsupportedResponseType,
            ),
            (
                AuthorizeRequest {
                    client_id: "other".into(),
                    ..f.request()
                },
                OAuthError::InvalidClient,
            ),
            (
                AuthorizeRequest {
                    redirect_uri: "https://evil.example/".into(),
                    ..f.request()
                },
                OAuthError::InvalidRedirectUri,
            ),
        ] {
            assert_eq!(
                f.core.authorize_start(&f.client, bad).await.unwrap_err(),
                expected
            );
        }
    })
}

#[test]
fn scope_limits_apply_before_deduplication_on_authorize_and_refresh() {
    block_on(async {
        let f = Fixture::new().await;
        let mut cfg = config();
        let at_limit = "s".repeat(4096);
        let oversized = "s".repeat(4097);
        cfg.scopes.extend([at_limit.clone(), oversized.clone()]);
        let core = OAuthCore::new(f.store.clone(), cfg).with_clock(f.clock.clone());
        let start = core
            .authorize_start(
                &f.client,
                AuthorizeRequest {
                    scope: at_limit,
                    ..f.request()
                },
            )
            .await
            .unwrap();
        assert_eq!(
            core.inspect_transaction(&start.tx_id)
                .await
                .unwrap()
                .scopes
                .len(),
            1
        );
        let tokens = f.tokens().await;
        let scoped = |scope| TokenRequest::RefreshToken {
            refresh_token: refresh_token(&tokens).into(),
            client_id: None,
            scope: Some(scope),
            resource: None,
        };
        for scope in [oversized, [READ; 65].join(" ")] {
            assert_eq!(
                core.authorize_start(
                    &f.client,
                    AuthorizeRequest {
                        scope: scope.clone(),
                        ..f.request()
                    }
                )
                .await
                .unwrap_err(),
                OAuthError::InvalidScope
            );
            assert_eq!(
                core.refresh_token(scoped(scope)).await.unwrap_err(),
                OAuthError::InvalidScope
            );
        }
        assert_eq!(
            core.refresh_token(scoped([READ; 64].join(" ")))
                .await
                .unwrap()
                .scope,
            READ
        );
    })
}

#[test]
fn consent_narrowing_denial_and_expiration() {
    block_on(async {
        let f = Fixture::new().await;
        let start = f.start().await;
        let tx = &start.tx_id;
        let pending = f.core.inspect_transaction(tx).await.unwrap();
        assert_eq!(pending.tx_hash, sha256_hex(tx));
        assert_eq!(pending.scopes, scopes(&[READ, WRITE]));
        for bad in [approval(&[]), approval(&[READ, "api/admin"])] {
            assert_eq!(
                f.core.approve_transaction(tx, bad).await.unwrap_err(),
                OAuthError::InvalidScope
            );
        }
        let denied = f.core.deny_transaction(tx).await.unwrap().redirect_url;
        assert_eq!(param(&denied, "error"), "access_denied");
        assert_eq!(param(&denied, "iss"), ISSUER);
        assert_eq!(param(&denied, "state"), STATE);
        assert!(f.core.inspect_transaction(tx).await.is_err());
        assert!(
            f.core
                .approve_transaction(tx, approval(&[READ]))
                .await
                .is_err()
        );
        let narrowed = f.core.exchange_code(f.code(&[READ]).await).await.unwrap();
        assert_eq!(narrowed.scope, READ);
        let expiring = f.start().await;
        f.clock.advance(600);
        assert!(f.core.inspect_transaction(&expiring.tx_id).await.is_err());
        assert!(
            f.core
                .approve_transaction(&expiring.tx_id, approval(&[READ]))
                .await
                .is_err()
        );
        assert!(f.core.deny_transaction(&expiring.tx_id).await.is_err());
    })
}

#[test]
fn omitted_redirect_still_requires_client_and_pkce() {
    block_on(async {
        let f = Fixture::new().await;
        for (id, verifier, valid) in [
            (f.client.client_id.as_str(), VERIFIER, true),
            ("another-client", VERIFIER, false),
            (f.client.client_id.as_str(), CHALLENGE, false),
        ] {
            let TokenRequest::AuthorizationCode { code, .. } = f.code(&[READ]).await else {
                unreachable!()
            };
            let result = f
                .core
                .exchange_code(TokenRequest::AuthorizationCode {
                    code,
                    client_id: id.into(),
                    code_verifier: verifier.into(),
                    redirect_uri: None,
                    resource: None,
                })
                .await;
            if valid {
                assert_eq!(result.unwrap().scope, READ);
            } else {
                assert_eq!(result.unwrap_err(), OAuthError::InvalidGrant);
            }
        }
    })
}

#[test]
fn failed_redemptions_burn_the_code() {
    block_on(async {
        let f = Fixture::new().await;
        for i in 0..7 {
            let valid = f.code(&[READ]).await;
            let mut bad = valid.clone();
            let TokenRequest::AuthorizationCode {
                client_id,
                redirect_uri,
                code_verifier,
                resource,
                ..
            } = &mut bad
            else {
                unreachable!()
            };
            match i {
                0 => *client_id = "other".into(),
                1 => *redirect_uri = Some(CALLBACK.replace("4242", "4243")),
                2 => *resource = Some("other".into()),
                3 => *code_verifier = "a".repeat(43),
                4 => *code_verifier = "a".repeat(42),
                5 => *code_verifier = "a".repeat(129),
                _ => *code_verifier = "%".repeat(43),
            }
            for attempt in [bad, valid] {
                assert_eq!(
                    f.core.exchange_code(attempt).await.unwrap_err(),
                    OAuthError::InvalidGrant
                );
            }
        }
        let expired = f.code(&[READ]).await;
        f.clock.advance(60);
        assert_eq!(
            f.core.exchange_code(expired).await.unwrap_err(),
            OAuthError::InvalidGrant
        );
        let valid = f.code(&[READ]).await;
        f.core.exchange_code(valid.clone()).await.unwrap();
        assert_eq!(
            f.core.exchange_code(valid).await.unwrap_err(),
            OAuthError::InvalidGrant
        );
    })
}

#[test]
fn rotation_narrowing_and_reuse_kill_every_access_token() {
    block_on(async {
        let f = Fixture::new().await;
        let original = f.tokens().await;
        assert_eq!(original.expires_in, 300);
        assert!(refresh_token(&original).starts_with("ort_"));
        assert!(original.access_token.starts_with("oat_"));
        for (id, resource, scope, error) in [
            (Some("wrong"), None, None, OAuthError::InvalidGrant),
            (None, Some("wrong"), None, OAuthError::InvalidGrant),
            (None, None, Some("api/admin"), OAuthError::InvalidScope),
            (None, None, Some(""), OAuthError::InvalidScope),
        ] {
            let req = TokenRequest::RefreshToken {
                refresh_token: refresh_token(&original).into(),
                client_id: id.map(String::from),
                resource: resource.map(String::from),
                scope: scope.map(String::from),
            };
            assert_eq!(f.core.refresh_token(req).await.unwrap_err(), error);
        }
        let next = f
            .core
            .refresh_token(TokenRequest::RefreshToken {
                refresh_token: refresh_token(&original).into(),
                client_id: Some(f.client.client_id.clone()),
                resource: Some(RESOURCE.into()),
                scope: Some(READ.into()),
            })
            .await
            .unwrap();
        assert_ne!(next.refresh_token, original.refresh_token);
        assert_eq!(next.scope, READ);
        assert!(f.live(&original).await && f.live(&next).await);
        let last = f.core.refresh_token(refresh(&next)).await.unwrap();
        assert_eq!(last.scope, "api/read api/write");
        assert_eq!(
            f.core.refresh_token(refresh(&original)).await.unwrap_err(),
            OAuthError::InvalidGrant
        );
        let (old, grant) = f
            .store
            .lookup_refresh_token(
                &sha256_hex(refresh_token(&original)),
                RefreshLookup::Inspect,
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(old.status, RefreshTokenStatus::Rotated);
        assert_eq!(grant.status, GrantStatus::Revoked);
        assert_eq!(
            grant.revocation_reason.as_deref(),
            Some("refresh_token_reuse")
        );
        for tokens in [&original, &next, &last] {
            assert!(!f.live(tokens).await);
        }
        assert_eq!(
            f.core.refresh_token(refresh(&last)).await.unwrap_err(),
            OAuthError::InvalidGrant
        );
    })
}

#[test]
fn spent_token_replay_after_idle_expiry_revokes_its_live_successor() {
    block_on(async {
        let f = Fixture::new().await;
        let first = f.tokens().await;
        f.clock.advance(config().refresh_idle_ttl - 1);
        let next = f.core.refresh_token(refresh(&first)).await.unwrap();
        f.clock.advance(2);
        let (spent, grant) = f
            .store
            .lookup_refresh_token(&sha256_hex(refresh_token(&first)), RefreshLookup::Inspect)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(spent.status, RefreshTokenStatus::Rotated);
        assert!(spent.expires_at < f.clock.now() && grant.active(f.clock.now()));
        f.core
            .revoke(refresh_token(&first), Some("wrong-client"))
            .await
            .unwrap();
        assert!(f.live(&next).await);
        assert_eq!(
            f.core.refresh_token(refresh(&first)).await.unwrap_err(),
            OAuthError::InvalidGrant
        );
        assert!(!f.live(&next).await);
    })
}

#[test]
fn store_conflict_itself_revokes_before_returning_to_the_core() {
    block_on(async {
        let f = Fixture::new().await;
        let first = f.tokens().await;
        let next = f.core.refresh_token(refresh(&first)).await.unwrap();
        let (mut refresh, _) = f
            .store
            .lookup_refresh_token(&sha256_hex(refresh_token(&next)), RefreshLookup::Inspect)
            .await
            .unwrap()
            .unwrap();
        let (mut access, _) = f
            .store
            .lookup_active_access_token(&sha256_hex(&next.access_token), f.clock.now())
            .await
            .unwrap()
            .unwrap();
        refresh.token_hash = sha256_hex("losing refresh");
        access.token_hash = sha256_hex("losing access");
        let outcome = f
            .store
            .rotate_refresh_token(
                &sha256_hex(refresh_token(&first)),
                f.clock.now(),
                refresh,
                access,
            )
            .await
            .unwrap();
        assert_eq!(outcome, RotateOutcome::Conflict);
        assert!(!f.live(&next).await);
        let grant = f
            .store
            .access_token_grant(&sha256_hex(&next.access_token))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            grant.revocation_reason.as_deref(),
            Some("refresh_token_reuse")
        );
        assert!(
            f.store
                .access_token_grant(&sha256_hex("losing access"))
                .await
                .unwrap()
                .is_none()
        );
    })
}

#[test]
fn response_lifetime_accounts_for_store_latency() {
    struct WriteClock(AtomicBool, u64);
    impl Clock for WriteClock {
        fn now(&self) -> u64 {
            if self.0.swap(true, Ordering::Relaxed) {
                100 + self.1
            } else {
                100
            }
        }
    }
    block_on(async {
        for seconds in [3, 300, 301] {
            let f = Fixture::new().await;
            let delayed = || {
                OAuthCore::new(f.store.clone(), config())
                    .with_clock(Arc::new(WriteClock(AtomicBool::new(false), seconds)))
            };
            let code = f.code(&[READ]).await;
            let tokens = f.tokens().await;
            let exchange = delayed().exchange_code(code).await.unwrap();
            let rotation = delayed().refresh_token(refresh(&tokens)).await.unwrap();
            f.clock.advance(seconds);
            for response in [exchange, rotation] {
                assert_eq!(response.expires_in, 300_u64.saturating_sub(seconds));
                assert_eq!(f.live(&response).await, seconds < 300);
                let next = f.core.refresh_token(refresh(&response)).await.unwrap();
                assert!(f.live(&next).await);
            }
        }
    })
}

#[test]
fn expiry_boundaries_are_exclusive_and_rotation_cannot_extend_absolute_lifetime() {
    block_on(async {
        let f = Fixture::new().await;
        let idle = f.tokens().await;
        let mut active = f.tokens().await;
        f.clock.advance(299);
        assert!(f.live(&active).await);
        f.clock.advance(1);
        assert!(!f.live(&active).await);
        let day = 86400;
        f.clock.advance(29 * day - 300);
        active = f.core.refresh_token(refresh(&active)).await.unwrap();
        f.clock.advance(day);
        assert!(f.core.refresh_token(refresh(&idle)).await.is_err());
        for delta in [28 * day, 29 * day, 3 * day - 1] {
            f.clock.advance(delta);
            active = f.core.refresh_token(refresh(&active)).await.unwrap();
        }
        assert_eq!(active.expires_in, 1);
        assert!(f.live(&active).await);
        f.clock.advance(1);
        assert!(!f.live(&active).await);
        assert!(f.core.refresh_token(refresh(&active)).await.is_err());
    })
}

#[test]
fn a_registration_expiring_mid_flow_bounds_consent_codes_and_grants() {
    block_on(async {
        let f = Fixture::new().await;
        f.clock.advance(f.client.expires_at - f.clock.now() - 1);
        let pending = f.start().await.tx_id;
        assert_eq!(
            f.core
                .inspect_transaction(&pending)
                .await
                .unwrap()
                .expires_at,
            f.client.expires_at
        );
        let code = f.code(&[READ]).await;
        let tokens = f.tokens().await;
        assert_eq!(tokens.expires_in, 1);
        f.clock.advance(1);
        assert_eq!(
            f.core.inspect_transaction(&pending).await.unwrap_err(),
            OAuthError::InvalidRequest
        );
        assert_eq!(
            f.core
                .approve_transaction(&pending, approval(&[READ]))
                .await
                .unwrap_err(),
            OAuthError::InvalidRequest
        );
        assert!(
            f.core
                .authorize_start(&f.client, f.request())
                .await
                .is_err()
        );
        assert!(f.core.exchange_code(code).await.is_err());
        assert!(!f.live(&tokens).await);
        assert!(f.core.refresh_token(refresh(&tokens)).await.is_err());
    })
}

#[test]
fn revocation_is_idempotent_and_checks_optional_client() {
    block_on(async {
        let f = Fixture::new().await;
        for access in [true, false] {
            let t = f.tokens().await;
            let token = if access {
                &t.access_token
            } else {
                refresh_token(&t)
            };
            f.core.revoke("unknown", None).await.unwrap();
            f.core
                .revoke(&format!("oat_{}", "A".repeat(43)), None)
                .await
                .unwrap();
            f.core.revoke(token, Some("someone else")).await.unwrap();
            assert!(f.live(&t).await);
            f.core
                .revoke(token, Some(&f.client.client_id))
                .await
                .unwrap();
            f.core.revoke(token, None).await.unwrap();
            assert!(!f.live(&t).await);
            assert!(f.core.refresh_token(refresh(&t)).await.is_err());
        }
    })
}

#[test]
fn denial_losing_to_approval_cannot_redirect() {
    struct PauseAfterRead(Barrier, AtomicBool);
    impl Clock for PauseAfterRead {
        fn now(&self) -> u64 {
            // inspect_transaction reads the clock after loading the record.
            if !self.1.swap(true, Ordering::Relaxed) {
                self.0.wait();
                self.0.wait();
            }
            100
        }
    }
    let f = block_on(Fixture::new());
    let tx = block_on(f.start()).tx_id;
    let pause = Arc::new(PauseAfterRead(Barrier::new(2), AtomicBool::new(false)));
    let core = OAuthCore::new(f.store.clone(), config()).with_clock(pause.clone());
    std::thread::scope(|s| {
        let denial = s.spawn(|| block_on(core.deny_transaction(&tx)));
        pause.0.wait();
        let approval = block_on(f.core.approve_transaction(&tx, approval(&[READ])));
        pause.0.wait();
        approval.unwrap();
        assert_eq!(
            denial.join().unwrap().unwrap_err(),
            OAuthError::InvalidRequest
        );
    });
}

// Both contenders read the same snapshot before either can commit.
struct RaceClock(Barrier, AtomicUsize);
impl Clock for RaceClock {
    fn now(&self) -> u64 {
        // Only the winning refresh reads the clock again after commit.
        if self.1.fetch_add(1, Ordering::Relaxed) < 2 {
            self.0.wait();
        }
        100
    }
}
fn race<T: Send>(attempt: impl Fn() -> Result<T, OAuthError> + Sync, expected: OAuthError) -> T {
    std::thread::scope(|s| {
        let a = s.spawn(&attempt);
        let b = s.spawn(&attempt);
        match (a.join().unwrap(), b.join().unwrap()) {
            (Ok(winner), Err(e)) | (Err(e), Ok(winner)) => {
                assert_eq!(e, expected);
                winner
            }
            _ => panic!("expected exactly one winner"),
        }
    })
}

#[test]
fn double_approval_has_one_winner_and_refresh_conflict_revokes_the_winner() {
    block_on(async {
        let f = Fixture::new().await;
        let tx = f.start().await.tx_id;
        let racing_core = || {
            OAuthCore::new(f.store.clone(), config())
                .with_clock(Arc::new(RaceClock(Barrier::new(2), AtomicUsize::new(0))))
        };
        let core = racing_core();
        race(
            || block_on(core.approve_transaction(&tx, approval(&[READ]))),
            OAuthError::InvalidRequest,
        );
        assert!(f.core.inspect_transaction(&tx).await.is_err());
        let token = f.tokens().await;
        let core = racing_core();
        let winner = race(
            || block_on(core.refresh_token(refresh(&token))),
            OAuthError::InvalidGrant,
        );
        assert!(!f.live(&winner).await);
        assert!(!f.live(&token).await);
        assert!(f.core.refresh_token(refresh(&winner)).await.is_err());
    })
}

struct Limit;
#[async_trait]
impl DcrRateLimiter for Limit {
    async fn allow(&self, key: &str) -> StoreResult<bool> {
        Ok(key != "blocked")
    }
}

#[test]
fn registration_enforces_public_client_metadata_limits_and_expiry() {
    block_on(async {
        let f = Fixture::new().await;
        let core = f.core.with_rate_limiter(Arc::new(Limit));
        assert_eq!(
            core.register_dcr(registration(), "blocked")
                .await
                .unwrap_err(),
            OAuthError::RateLimited
        );
        for (bad, expected) in [
            (
                DcrRegistrationRequest {
                    token_endpoint_auth_method: Some("client_secret_basic".into()),
                    ..registration()
                },
                OAuthError::InvalidClientMetadata,
            ),
            (
                DcrRegistrationRequest {
                    client_name: Some("é".repeat(129)),
                    ..registration()
                },
                OAuthError::InvalidClientMetadata,
            ),
            (
                DcrRegistrationRequest {
                    grant_types: Some(vec!["Authorization_Code".into(), " code".into()]),
                    ..registration()
                },
                OAuthError::InvalidClientMetadata,
            ),
            (
                DcrRegistrationRequest {
                    grant_types: Some(vec!["refresh_token".into()]),
                    ..registration()
                },
                OAuthError::InvalidClientMetadata,
            ),
            (
                DcrRegistrationRequest {
                    grant_types: Some(vec![]),
                    ..registration()
                },
                OAuthError::InvalidClientMetadata,
            ),
            (
                DcrRegistrationRequest {
                    response_types: Some(vec![]),
                    ..registration()
                },
                OAuthError::InvalidClientMetadata,
            ),
            (
                DcrRegistrationRequest {
                    response_types: Some(vec!["code token".into()]),
                    ..registration()
                },
                OAuthError::InvalidClientMetadata,
            ),
            (
                DcrRegistrationRequest {
                    response_types: Some(vec!["token".into()]),
                    ..registration()
                },
                OAuthError::InvalidClientMetadata,
            ),
            (
                DcrRegistrationRequest {
                    redirect_uris: vec![],
                    ..registration()
                },
                OAuthError::InvalidRedirectUri,
            ),
            (
                DcrRegistrationRequest {
                    redirect_uris: vec![CALLBACK.into(); 11],
                    ..registration()
                },
                OAuthError::InvalidRedirectUri,
            ),
            (
                DcrRegistrationRequest {
                    redirect_uris: vec![CALLBACK.into(), "http://evil.com/".into()],
                    ..registration()
                },
                OAuthError::InvalidRedirectUri,
            ),
        ] {
            assert_eq!(core.register_dcr(bad, "key").await.unwrap_err(), expected);
        }
        let id = core
            .register_dcr(
                DcrRegistrationRequest {
                    client_name: Some("é".repeat(128)),
                    redirect_uris: vec![CALLBACK.into(); 10],
                    grant_types: Some(vec!["refresh_token".into(), "authorization_code".into()]),
                    response_types: Some(vec!["code".into()]),
                    token_endpoint_auth_method: Some("none".into()),
                },
                "key",
            )
            .await
            .unwrap()
            .client_id;
        assert!(
            f.store
                .get_client(&id, f.client.expires_at)
                .await
                .unwrap()
                .is_none()
        );
    })
}

#[test]
fn no_credentials_in_debug_output() {
    block_on(async {
        let f = Fixture::new().await;
        let start = f.start().await;
        let tx = f.core.inspect_transaction(&start.tx_id).await.unwrap();
        let decision = f
            .core
            .approve_transaction(&start.tx_id, approval(&[READ]))
            .await
            .unwrap();
        let code = param(&decision.redirect_url, "code");
        let record = f
            .store
            .consume_auth_code(&sha256_hex(&code))
            .await
            .unwrap()
            .unwrap();
        let request = f.code(&[READ]).await;
        let tokens = f.core.exchange_code(request.clone()).await.unwrap();
        let refresh = refresh(&tokens);
        let debug =
            format!("{start:?}{tx:?}{decision:?}{record:?}{request:?}{tokens:?}{refresh:?}");
        for secret in [
            "otx_",
            "oac_",
            "ort_",
            "oat_",
            VERIFIER,
            "code_verifier",
            STATE,
            CHALLENGE,
        ] {
            assert!(!debug.contains(secret));
        }
    })
}

#[path = "clients/mod.rs"]
mod clients;

#[cfg(all(feature = "auth", not(target_arch = "wasm32")))]
#[path = "auth/mod.rs"]
mod auth;
