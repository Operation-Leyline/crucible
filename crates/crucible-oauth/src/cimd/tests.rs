use super::{
    CimdPolicy, CimdStore, MAX_BYTES, document, fetch, pinned_client, public, valid_addresses,
};
use crate::{
    ClientKind, ClientRecord, ManualClock, MemoryOAuthStore, OAuthError, redirect::NativeCallbacks,
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

const ID: &str = "https://client.example/clients/metadata";
const JSON: &str = "application/json";

#[test]
fn canonical_domain_and_prefix() {
    let any = CimdPolicy::allow_any_https_host();
    for id in [
        "http://client.example/a",
        "https://client.example",
        "https://client.example/",
        "https://USER@client.example/a",
        "https://client.example/a?",
        "https://client.example/a#",
        "https://client.example/a/./b",
        "https://client.example/a/../b",
        "https://client.example/a/%2e%2e/b",
        "https://client.example/a/%252e%252e/b",
        "https://client.example/a/%2f..",
        "https://Client.example/a",
        "https://client.example:443/a",
        "https://127.0.0.1/a",
        "https://[::1]/a",
        "https://[::ffff:169.254.169.254]/a",
        "https://2130706433/a",
        "https://client.example/bad%",
    ] {
        assert!(any.allowed(id).is_none(), "{id}");
    }
    assert!(any.allowed(ID).is_some());
    let policy =
        CimdPolicy::allowlist(["https://client.example/clients", "https://chatgpt.com/"]).unwrap();
    assert!(policy.allowed(ID).is_some());
    assert!(policy.allowed("https://chatgpt.com/x").is_some());
    for id in [
        "https://client.example/clients2",
        "https://client.example/clients/..;param/outside",
        "https://client.example/clients/..%3bparam/outside",
        "https://client.example/clients/..%3Bparam/outside",
        "https://client.example:8443/clients/x",
        "https://sub.client.example/clients/x",
        "https://client.example.evil/clients/x",
    ] {
        assert!(policy.allowed(id).is_none());
    }
    assert!(CimdPolicy::allowlist(["http://example.com/"]).is_err());
}

#[test]
fn reject_the_entire_answer_for_any_nonpublic_address() {
    let good = "8.8.8.8:443".parse().unwrap();
    assert!(!valid_addresses(&[]));
    assert!(valid_addresses(&[
        good,
        "[2606:4700:4700::1111]:443".parse().unwrap()
    ]));
    for ip in [
        "0.1.2.3",
        "10.0.0.1",
        "100.64.0.1",
        "100.127.255.255",
        "127.1.2.3",
        "169.254.169.254",
        "172.16.0.1",
        "172.31.255.255",
        "192.168.1.1",
        "224.0.0.1",
        "240.0.0.1",
        "255.255.255.255",
        "::",
        "::1",
        "fc00::1",
        "fd00::1",
        "fe80::1",
        "ff00::1",
        "::ffff:169.254.169.254",
        "::ffff:127.0.0.1",
        "64:ff9b::a9fe:a9fe",
        "2002:7f00:1::",
    ] {
        let bad = std::net::SocketAddr::new(ip.parse().unwrap(), 443);
        assert!(!valid_addresses(&[good, bad]), "{ip}");
    }
    assert!(public("::ffff:8.8.8.8".parse().unwrap()));
}

#[tokio::test]
async fn public_dns_answer_reaches_connector_unchanged() {
    let policy = CimdPolicy::allowlist(["https://client.example/clients/"]).unwrap();
    let addresses = [
        "8.8.8.8:443".parse().unwrap(),
        "[2606:4700:4700::1111]:443".parse().unwrap(),
    ];
    let mut received = None;
    let result = policy
        .resolve_with(
            &MemoryOAuthStore::default(),
            &ManualClock::new(0),
            ID,
            async |url, slot| {
                fetch(
                    url,
                    slot,
                    &NativeCallbacks::default(),
                    async move |_, _| Some(addresses.to_vec()),
                    |host, addrs| {
                        received = Some((host.to_owned(), addrs.to_vec()));
                        None // Stop before opening a real socket.
                    },
                )
                .await
            },
        )
        .await;
    assert_eq!(
        received,
        Some(("client.example".to_owned(), addresses.to_vec()))
    );
    assert_eq!(result.unwrap_err(), OAuthError::InvalidClient);
}

#[tokio::test(start_paused = true)]
async fn metadata_ready_at_deadline_is_not_cached_as_a_success() {
    let policy = CimdPolicy::allow_any_https_host();
    let store = MemoryOAuthStore::default();
    let result = policy
        .resolve_with(&store, &ManualClock::new(0), ID, async |_, slot| {
            tokio::time::sleep_until(slot.deadline).await;
            Some((record(), 600))
        })
        .await;
    assert_eq!(result.unwrap_err(), OAuthError::InvalidClient);
    assert!(store.get_cimd(ID).await.unwrap().unwrap().client.is_none());
}

#[tokio::test(start_paused = true)]
async fn dns_ready_at_deadline_does_not_connect_even_before_timer_poll() {
    let slot = std::sync::Arc::new(super::FetchSlot {
        _guard: std::sync::Arc::new(tokio::sync::Mutex::new(()))
            .lock_owned()
            .await,
        deadline: tokio::time::Instant::now() + super::TIMEOUT,
    });
    let result = fetch(
        ID.parse().unwrap(),
        slot,
        &NativeCallbacks::default(),
        async |_, _| {
            tokio::time::advance(super::TIMEOUT).await;
            Some(vec!["8.8.8.8:443".parse().unwrap()])
        },
        |_, _| panic!("elapsed DNS started a connection"),
    )
    .await;
    assert!(result.is_none());
}

#[tokio::test]
async fn mixed_dns_answer_never_reaches_the_connector() {
    let policy = CimdPolicy::allowlist(["https://client.example/"]).unwrap();
    let store = MemoryOAuthStore::default();
    let (observed, mut lookup) = tokio::sync::oneshot::channel();
    let result = policy
        .resolve_with(&store, &ManualClock::new(0), ID, async |url, slot| {
            fetch(
                url,
                slot,
                &NativeCallbacks::default(),
                async move |host, port| {
                    observed.send((host, port)).unwrap();
                    Some(vec![
                        "8.8.8.8:443".parse().unwrap(),
                        "192.0.2.1:443".parse().unwrap(),
                    ])
                },
                |_, _| panic!("mixed answer reached connector"),
            )
            .await
        })
        .await;
    assert_eq!(result.unwrap_err(), OAuthError::InvalidClient);
    assert_eq!(
        lookup.try_recv().unwrap(),
        ("client.example".to_owned(), 443)
    );
    assert!(store.get_cimd(ID).await.unwrap().unwrap().client.is_none());
}

#[tokio::test(start_paused = true)]
async fn timeout_holds_slot_until_resolver_finishes_without_connecting() {
    let policy = CimdPolicy::allow_any_https_host();
    let store = MemoryOAuthStore::default();
    let (finish, pending) = tokio::sync::oneshot::channel();
    let result = policy
        .resolve_with(&store, &ManualClock::new(0), ID, async |url, slot| {
            fetch(
                url,
                slot,
                &NativeCallbacks::default(),
                async move |_, _| {
                    pending.await.unwrap();
                    Some(vec!["8.8.8.8:443".parse().unwrap()])
                },
                |_, _| panic!("late DNS response reached connector"),
            )
            .await
        })
        .await;
    assert_eq!(result.unwrap_err(), OAuthError::InvalidClient);
    let busy = || {
        policy
            .slots
            .iter()
            .filter(|slot| slot.try_lock().is_err())
            .count()
    };
    assert_eq!(busy(), 1);
    finish.send(()).unwrap();
    for slot in &policy.slots {
        drop(
            tokio::time::timeout(std::time::Duration::from_secs(1), slot.lock())
                .await
                .unwrap(),
        );
    }
    assert_eq!(busy(), 0);
}

fn metadata() -> Value {
    json!({"client_id":ID,"redirect_uris":["https://client.example/cb"]})
}

// Exercise the actual pinned transport and streaming reader without
// permitting loopback or plaintext in the policy's fetch path.
async fn mock(status: u16, media: &'static str, body: String) -> Option<(ClientRecord, u64)> {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = [0; 2048];
        let mut n = 0;
        while !request[..n].ends_with(b"\r\n\r\n") {
            let read = stream.read(&mut request[n..]).await.unwrap();
            assert!(read > 0);
            n += read;
        }
        let mut reply = format!(
            "HTTP/1.1 {status} Test\r\nContent-Type: {media}\r\nLocation: /other\r\nCache-Control: public, MAX-AGE=701\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
        );
        for chunk in body.as_bytes().chunks(1024) {
            reply.push_str(&format!(
                "{:x}\r\n{}\r\n",
                chunk.len(),
                std::str::from_utf8(chunk).unwrap()
            ));
        }
        reply.push_str("0\r\n\r\n");
        stream.write_all(reply.as_bytes()).await.unwrap();
    });
    let response = pinned_client("mock.invalid", &[address])
        .unwrap()
        .get("http://mock.invalid/id")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), status);
    server.await.unwrap();
    document(response, ID, &NativeCallbacks::default()).await
}

#[tokio::test]
async fn pinned_transport_rejects_redirects_wrong_types_and_oversized_chunked_bodies() {
    let valid = metadata().to_string();
    assert!(mock(302, JSON, valid.clone()).await.is_none());
    assert!(mock(200, "text/html", valid.clone()).await.is_none());
    assert!(
        mock(200, "application/json; charset=utf-8", valid.clone())
            .await
            .is_some()
    );
    let exact = format!("{valid}{}", " ".repeat(MAX_BYTES - valid.len()));
    let (record, ttl) = mock(200, JSON, exact.clone()).await.unwrap();
    assert_eq!(record.client_id, ID);
    assert_eq!(ttl, 701);
    assert!(mock(200, JSON, format!("{exact} ")).await.is_none());
}

#[tokio::test]
async fn check_public_client_identity_and_bounds() {
    let mut doc = metadata();
    doc["redirect_uris"] = json!(vec!["https://client.example/cb"; 10]);
    assert!(mock(200, JSON, doc.to_string()).await.is_some());
    for (key, value) in [
        ("client_id", json!("https://client.example/other")),
        ("token_endpoint_auth_method", json!("client_secret_basic")),
        ("token_endpoint_auth_method", Value::Null),
        (
            "redirect_uris",
            json!(["https://client.example/cb", "http://evil.example/cb"]),
        ),
        (
            "redirect_uris",
            json!(vec!["https://client.example/cb"; 11]),
        ),
        ("client_name", json!("x".repeat(129))),
    ] {
        let mut doc = metadata();
        doc[key] = value;
        assert!(mock(200, JSON, doc.to_string()).await.is_none(), "{key}");
    }
}

#[tokio::test(start_paused = true)]
async fn timeout_is_negative_cached_and_cannot_displace_a_concurrent_success() {
    let policy = CimdPolicy::allow_any_https_host();
    let clock = ManualClock::new(10);
    let store = MemoryOAuthStore::default();
    let start = tokio::time::Instant::now();
    let timeout = policy
        .resolve_with(&store, &clock, ID, async |_, _| {
            std::future::pending().await
        })
        .await;
    assert_eq!(timeout.unwrap_err(), OAuthError::InvalidClient);
    assert!(start.elapsed() >= super::TIMEOUT);
    let negative = store.get_cimd(ID).await.unwrap().unwrap();
    assert!(negative.client.is_none());
    assert_eq!(negative.fresh_until, 70);

    clock.advance(60);
    let slow = policy.resolve_with(&store, &clock, ID, async |_, _| {
        std::future::pending().await
    });
    // Separate instances still race across processes.
    let other = CimdPolicy::allow_any_https_host();
    let fast = other.resolve_with(&store, &clock, ID, async |_, _| Some((record(), 600)));
    let (late, winner) = tokio::join!(biased; slow,fast);
    assert_eq!(winner.unwrap().client_id, ID);
    assert_eq!(late.unwrap().client_id, ID);
    assert_eq!(store.get_cimd(ID).await.unwrap().unwrap().fresh_until, 670);
}

#[tokio::test]
async fn reject_before_store_and_propagate_read_errors_before_dns() {
    let store = crate::memory_store::tests::unavailable();
    let policy = CimdPolicy::allowlist(["https://client.example/"]).unwrap();
    for (id, expected) in [
        (ID, OAuthError::TemporarilyUnavailable),
        ("https://other.example/doc", OAuthError::InvalidClient),
    ] {
        let result = policy
            .resolve_with(store.as_ref(), &ManualClock::new(10), id, async |_, _| {
                panic!("unexpected fetch")
            })
            .await;
        assert_eq!(result.unwrap_err(), expected);
    }
}

#[tokio::test(start_paused = true)]
async fn concurrent_misses_share_one_load_and_busy_slots_time_out() {
    let store = MemoryOAuthStore::default();
    let clock = ManualClock::new(10);
    let policy = CimdPolicy::allow_any_https_host();
    let first = policy.resolve_with(&store, &clock, ID, async |_, _| {
        tokio::task::yield_now().await;
        Some((record(), 600))
    });
    let second = policy.resolve_with(&store, &clock, ID, async |_, _| panic!("duplicate fetch"));
    let (first, second) = tokio::join!(biased;first,second);
    assert_eq!(first.unwrap().client_id, ID);
    assert_eq!(second.unwrap().client_id, ID);

    let _busy = policy.slots.each_ref().map(|slot| slot.try_lock().unwrap());
    let miss = policy
        .resolve_with(&store, &clock, "https://other.example/doc", async |_, _| {
            panic!("unbounded fetch")
        })
        .await;
    assert_eq!(miss.unwrap_err(), OAuthError::TemporarilyUnavailable);
    assert!(
        policy
            .resolve_with(&store, &clock, ID, async |_, _| panic!())
            .await
            .is_ok()
    );
}

#[tokio::test(start_paused = true)]
async fn late_slot_release_cannot_start_a_cold_fetch() {
    let policy = CimdPolicy::allow_any_https_host();
    let busy = policy.slots.each_ref().map(|slot| slot.try_lock().unwrap());
    let store = MemoryOAuthStore::default();
    let clock = ManualClock::new(10);
    let mut waiting =
        std::pin::pin!(policy.resolve_with(&store, &clock, ID, async |_, _| panic!("late fetch")));
    // Withhold the second poll until both lock and timer are ready.
    std::future::poll_fn(|cx| {
        assert!(waiting.as_mut().poll(cx).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    tokio::time::advance(super::TIMEOUT).await;
    drop(busy);
    assert_eq!(
        waiting.await.unwrap_err(),
        OAuthError::TemporarilyUnavailable
    );
}

#[tokio::test(start_paused = true)]
async fn slot_timeout_rechecks_for_a_concurrent_cache_fill() {
    let store = MemoryOAuthStore::default();
    let clock = ManualClock::new(10);
    let policy = CimdPolicy::allow_any_https_host();
    let other = CimdPolicy::allow_any_https_host();
    let _busy = policy.slots.each_ref().map(|slot| slot.try_lock().unwrap());
    let waiting = policy.resolve_with(&store, &clock, ID, async |_, _| panic!("duplicate fetch"));
    let filling = other.resolve_with(&store, &clock, ID, async |_, _| Some((record(), 600)));
    let (waiter, winner) = tokio::join!(biased; waiting, filling);
    assert_eq!(winner.unwrap().client_id, ID);
    assert_eq!(waiter.unwrap().client_id, ID);
}

#[tokio::test]
async fn fresh_negative_yields_to_a_concurrent_success() {
    let policy = CimdPolicy::allow_any_https_host();
    let store = MemoryOAuthStore::default();
    let clock = ManualClock::new(10);
    let slow = policy.resolve_with(&store, &clock, ID, async |_, _| {
        tokio::task::yield_now().await;
        Some((record(), 600))
    });
    let other = CimdPolicy::allow_any_https_host();
    let failure = other.resolve_with(&store, &clock, ID, async |_, _| None);
    let (success, failed) = tokio::join!(biased;slow,failure);
    assert_eq!(failed.unwrap_err(), OAuthError::InvalidClient);
    assert_eq!(success.unwrap().client_id, ID);
    let entry = store.get_cimd(ID).await.unwrap().unwrap();
    assert_eq!(entry.client.unwrap().client_id, ID);
    assert_eq!(entry.fresh_until, 610);
}

#[tokio::test]
async fn failed_cache_write_surfaces_after_a_valid_fetch() {
    let store = MemoryOAuthStore::default();
    let result = CimdPolicy::allow_any_https_host()
        .resolve_with(&store, &ManualClock::new(10), ID, async |_, _| {
            crate::memory_store::tests::poison(&store);
            Some((record(), 600))
        })
        .await;
    assert_eq!(result.unwrap_err(), OAuthError::TemporarilyUnavailable);
}

#[tokio::test]
async fn absent_cache_control_defaults_to_one_hour() {
    let response = http::Response::builder()
        .header("content-type", JSON)
        .body(metadata().to_string())
        .unwrap();
    assert_eq!(
        document(response.into(), ID, &NativeCallbacks::default())
            .await
            .unwrap()
            .1,
        3600
    );
}

#[test]
fn cache_control_ignores_directives_inside_quoted_extensions() {
    for (value, expected) in [
        (r#"example="first,max-age=600,last""#, 3600),
        (r#"x="quoted\",max-age=600,last", max-age="720""#, 720),
        ("max-age=900, max-age=500", 500),
        ("max-age=+500", 3600),
        ("max-age=18446744073709551616", u64::MAX),
    ] {
        let mut headers = http::HeaderMap::new();
        headers.insert(http::header::CACHE_CONTROL, value.parse().unwrap());
        assert_eq!(super::max_age(&headers), expected, "{value}");
    }
    let mut headers = http::HeaderMap::new();
    headers.insert(
        http::header::CACHE_CONTROL,
        http::HeaderValue::from_bytes(b"example=\"\xff,max-age=999\", max-age=300").unwrap(),
    );
    assert_eq!(super::max_age(&headers), 300);
}

fn record() -> ClientRecord {
    ClientRecord {
        client_id: ID.into(),
        kind: ClientKind::Cimd,
        client_name: None,
        redirect_uris: vec!["https://client.example/cb".into()],
        refresh_allowed: true,
        expires_at: u64::MAX,
    }
}

#[tokio::test]
async fn policy_precedes_cache_and_network_and_expired_entries_are_replaced() {
    let policy = CimdPolicy::allow_any_https_host();
    let restricted = CimdPolicy::allowlist(["https://other.example/"]).unwrap();
    let store = MemoryOAuthStore::default();
    let clock = ManualClock::new(10);
    for (max_age, ttl) in [(0, 300), (600, 600), (1000000, 86400)] {
        let record = policy
            .resolve_with(&store, &clock, ID, async |_, _| Some((record(), max_age)))
            .await
            .unwrap();
        assert_eq!(record.expires_at, u64::MAX);
        clock.advance(ttl - 1);
        assert!(
            policy
                .resolve_with(&store, &clock, ID, async |_, _| panic!())
                .await
                .is_ok()
        );
        assert_eq!(
            restricted
                .resolve_with(&store, &clock, ID, async |_, _| panic!())
                .await
                .unwrap_err(),
            OAuthError::InvalidClient
        );
        clock.advance(1);
        assert!(
            policy
                .resolve_with(&store, &clock, ID, async |_, _| None)
                .await
                .is_err()
        );
        assert!(store.get_cimd(ID).await.unwrap().unwrap().client.is_none());
        clock.advance(59);
        assert!(
            policy
                .resolve_with(&store, &clock, ID, async |_, _| panic!())
                .await
                .is_err()
        );
        clock.advance(1);
    }
}
