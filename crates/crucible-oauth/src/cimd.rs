//! Client ID Metadata Documents for public clients.
use crate::{
    ClientKind, ClientRecord, Clock, DcrPolicy, OAuthError, OAuthStore, StoreResult,
    client_metadata::ClientMetadata, redirect::NativeCallbacks,
};
use async_trait::async_trait;
use http::{HeaderMap, header};
use serde::{Deserialize, Serialize};
use std::{
    hash::{BuildHasher, RandomState},
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::{Mutex, OwnedMutexGuard},
    time::Instant,
};
use url::Url;

const TIMEOUT: Duration = Duration::from_secs(3);
const MAX_BYTES: usize = 16 * 1024;

/// Freshness is independent of the authorization lifetime. A missing client
/// represents a short-lived negative result.
#[derive(Clone, Serialize, Deserialize)]
pub struct CimdEntry {
    pub client: Option<ClientRecord>,
    pub fresh_until: u64,
}

/// The replaceable metadata cache required when enabling CIMD. Keep these
/// keys separate from the insert-only DCR registry. Store errors propagate
/// so an outage cannot silently disable caching and amplify outbound traffic.
/// Implementations must bound read and write time, including retries. Cache
/// operations run outside the network fetch deadline and can hold a slot.
#[async_trait]
pub trait CimdStore: OAuthStore {
    async fn get_cimd(&self, id: &str) -> StoreResult<Option<CimdEntry>>;
    /// Atomically install and return this result, or return a fresh winning
    /// entry. A success can replace a negative entry, never the reverse.
    async fn put_cimd(&self, id: &str, now: u64, entry: CimdEntry) -> StoreResult<CimdEntry>;
}

struct FetchSlot {
    _guard: OwnedMutexGuard<()>,
    deadline: Instant,
}

/// Create one policy per long-lived Tokio runtime. Drain requests before
/// shutdown. Background shutdown can leave system resolver jobs running
/// after Tokio drops the tasks that account for their slots.
pub struct CimdPolicy {
    prefixes: Option<Vec<Url>>,
    // A fixed set of keyed locks coalesces misses without retaining one
    // synchronization object per attacker-controlled URL.
    slots: [Arc<Mutex<()>>; 16],
    hash: RandomState,
}

impl CimdPolicy {
    /// Permit only these exact HTTPS origins and path prefixes. A prefix
    /// ending in "/" allows descendants. Otherwise match on a segment boundary.
    pub fn allowlist(
        prefixes: impl IntoIterator<Item = impl AsRef<str>>,
    ) -> Result<Self, OAuthError> {
        let prefixes = prefixes
            .into_iter()
            .map(|p| parse(p.as_ref()).ok_or(OAuthError::InvalidClient))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            prefixes: Some(prefixes),
            slots: Default::default(),
            hash: RandomState::new(),
        })
    }

    /// Opt in to fetching from arbitrary public HTTPS domains.
    pub fn allow_any_https_host() -> Self {
        Self {
            prefixes: None,
            slots: Default::default(),
            hash: RandomState::new(),
        }
    }

    fn allowed(&self, id: &str) -> Option<Url> {
        let url = parse(id)?;
        if url.path() == "/"
            || self.prefixes.as_ref().is_some_and(|list| {
                !list.iter().any(|p| {
                    url.origin() == p.origin()
                        && url.path().strip_prefix(p.path()).is_some_and(|rest| {
                            p.path().ends_with('/') || rest.is_empty() || rest.starts_with('/')
                        })
                })
            })
        {
            return None;
        }
        Some(url)
    }

    /// Apply policy before even consulting a shared cache.
    ///
    /// Run inside a Tokio runtime with I/O and time enabled. A cache miss
    /// uses its DNS resolver, socket driver and timeout timer. A document may
    /// name the callbacks in `native`. Check them again on authorization,
    /// since a cached document can outlive a change to that list.
    pub async fn resolve(
        &self,
        store: &dyn CimdStore,
        clock: &dyn Clock,
        native: &NativeCallbacks,
        id: &str,
    ) -> Result<ClientRecord, OAuthError> {
        self.resolve_with(store, clock, id, async |url, slot| {
            fetch(url, slot, native, lookup, pinned_client).await
        })
        .await
    }

    async fn resolve_with(
        &self,
        store: &dyn CimdStore,
        clock: &dyn Clock,
        id: &str,
        load: impl AsyncFnOnce(Url, Arc<FetchSlot>) -> Option<(ClientRecord, u64)>,
    ) -> Result<ClientRecord, OAuthError> {
        let url = self.allowed(id).ok_or(OAuthError::InvalidClient)?;
        let cached = async || -> Result<_, OAuthError> {
            Ok(store
                .get_cimd(id)
                .await?
                .filter(|hit| clock.now() < hit.fresh_until))
        };
        if let Some(hit) = cached().await? {
            return hit.client_for(id);
        }

        let index = self.hash.hash_one(id) as usize % self.slots.len();
        let wait_until = Instant::now() + TIMEOUT;
        let guard = tokio::time::timeout_at(wait_until, self.slots[index].clone().lock_owned())
            .await
            .ok()
            .filter(|_| Instant::now() < wait_until);
        // A concurrent lookup may have installed either kind of result,
        // including while we were waiting behind other readers.
        if let Some(hit) = cached().await? {
            return hit.client_for(id);
        }
        let slot = Arc::new(FetchSlot {
            _guard: guard.ok_or(OAuthError::TemporarilyUnavailable)?,
            deadline: Instant::now() + TIMEOUT,
        });
        let result = tokio::time::timeout_at(slot.deadline, load(url, slot.clone()))
            .await
            .ok()
            .flatten()
            .filter(|_| Instant::now() < slot.deadline);
        let now = clock.now();
        store
            .put_cimd(id, now, cache_entry(result, now))
            .await?
            .client_for(id)
    }
}

impl CimdEntry {
    fn client_for(self, id: &str) -> Result<ClientRecord, OAuthError> {
        self.client
            .filter(|c| c.kind == ClientKind::Cimd && c.client_id == id)
            .ok_or(OAuthError::InvalidClient)
    }
}

fn cache_entry(result: Option<(ClientRecord, u64)>, now: u64) -> CimdEntry {
    let (client, ttl) = match result {
        Some((record, ttl)) => (Some(record), ttl.clamp(300, 86400)),
        None => (None, 60),
    };
    CimdEntry {
        client,
        fresh_until: now.saturating_add(ttl),
    }
}

fn parse(raw: &str) -> Option<Url> {
    if raw.len() > 2048 {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    let domain = url.domain()?;
    // Upstreams can decode separators or strip matrix parameters before
    // normalizing dot segments. Neither may allow escaping a trusted prefix.
    if url.as_str() != raw
        || url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || domain.len() > 253
        || !domain.contains('.')
        || domain.split('.').any(|l| {
            l.is_empty()
                || l.len() > 63
                || l.starts_with('-')
                || l.ends_with('-')
                || !l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        || url.path().contains(';')
        || url.path().split('%').skip(1).any(|s| {
            s.get(..2)
                .filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit()))
                .and_then(|h| u8::from_str_radix(h, 16).ok())
                .is_none_or(|b| matches!(b, 0..=31 | b'/' | b'\\' | b'%' | b'.' | b';'))
        })
    {
        return None;
    }
    Some(url)
}

fn public(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => !matches!(
            ip.octets(),
            [0 | 10 | 127 | 224..=255, ..]
                | [100, 64..=127, ..]
                | [169, 254, ..]
                | [172, 16..=31, ..]
                | [192, 168, ..]
                | [192, 0, 0 | 2, _]
                | [192, 88, 99, _]
                | [198, 18 | 19, ..]
                | [198, 51, 100, _]
                | [203, 0, 113, _]
        ),
        // Only globally routed unicast, excluding transition, documentation
        // and special-purpose networks. IPv4-mapped addresses went through V4.
        IpAddr::V6(ip) => {
            matches!(ip.segments(), [0x2000..=0x3fff, ..])
                && !matches!(
                    ip.segments(),
                    [0x2001, 0..=0x1ff | 0xdb8, ..] | [0x2002, ..] | [0x3fff, 0..=0xfff, ..]
                )
        }
    }
}

fn valid_addresses(addrs: &[SocketAddr]) -> bool {
    !addrs.is_empty() && addrs.iter().all(|a| public(a.ip()))
}

async fn lookup(host: String, port: u16) -> Option<Vec<SocketAddr>> {
    Some(tokio::net::lookup_host((host, port)).await.ok()?.collect())
}

async fn fetch<F>(
    url: Url,
    slot: Arc<FetchSlot>,
    native: &NativeCallbacks,
    resolve: impl FnOnce(String, u16) -> F,
    connect: impl FnOnce(&str, &[SocketAddr]) -> Option<reqwest::Client>,
) -> Option<(ClientRecord, u64)>
where
    F: Future<Output = Option<Vec<SocketAddr>>> + Send + 'static,
{
    let deadline = slot.deadline;
    let host = url.domain()?;
    let lookup = resolve(host.to_owned(), url.port_or_known_default()?);
    // Tokio's system resolver can keep blocking after our deadline. Keep
    // its slot until it finishes. Only the caller can start the connection.
    let addrs = tokio::spawn(async move {
        let _slot = slot;
        lookup.await
    })
    .await
    .ok()??;
    // A delayed poll can observe both a ready DNS task and an elapsed timer.
    if !valid_addresses(&addrs) || Instant::now() >= deadline {
        return None;
    }
    let client = connect(host, &addrs)?;
    let remaining = deadline
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())?;
    let response = client
        .get(url.clone())
        .timeout(remaining)
        .send()
        .await
        .ok()?;
    document(response, url.as_str(), native).await
}

fn pinned_client(host: &str, addrs: &[SocketAddr]) -> Option<reqwest::Client> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    // No ambient proxy or shared pool may perform a second DNS resolution.
    reqwest::Client::builder()
        .no_proxy()
        .resolve_to_addrs(host, addrs)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(2))
        .timeout(TIMEOUT)
        .build()
        .ok()
}

pub(crate) async fn document(
    mut response: reqwest::Response,
    id: &str,
    native: &NativeCallbacks,
) -> Option<(ClientRecord, u64)> {
    if response.status() != 200 {
        return None;
    }
    let mut types = response.headers().get_all(header::CONTENT_TYPE).iter();
    let media = types.next()?.to_str().ok()?;
    if types.next().is_some()
        || media.contains(',')
        || !media
            .split(';')
            .next()?
            .trim()
            .eq_ignore_ascii_case("application/json")
    {
        return None;
    }
    let ttl = max_age(response.headers());
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if chunk.len() > MAX_BYTES - bytes.len() {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    let metadata: ClientMetadata = serde_json::from_slice(&bytes).ok()?;
    if metadata.client_id.as_deref() != Some(id) {
        return None;
    }
    let registration = metadata.into_registration().ok()?;
    registration.validate(&DcrPolicy::default(), native).ok()?;
    Some((
        ClientRecord {
            kind: ClientKind::Cimd,
            client_id: id.to_owned(),
            refresh_allowed: registration.refresh_allowed(),
            client_name: registration.client_name,
            redirect_uris: registration.redirect_uris,
            // The grant TTL bounds each session. Metadata freshness only gates new requests.
            expires_at: u64::MAX,
        },
        ttl,
    ))
}

fn max_age(headers: &HeaderMap) -> u64 {
    headers
        .get_all(header::CACHE_CONTROL)
        .iter()
        .flat_map(|v| {
            // Extensions may contain commas and escaped quotes.
            let mut quoted = false;
            let mut escaped = false;
            v.as_bytes().split(move |&c| {
                if escaped {
                    escaped = false;
                } else if quoted && c == b'\\' {
                    escaped = true;
                } else if c == b'"' {
                    quoted = !quoted;
                }
                !quoted && c == b','
            })
        })
        .filter_map(|d| {
            let (name, value) = std::str::from_utf8(d).ok()?.split_once('=')?;
            if !name.trim_ascii().eq_ignore_ascii_case("max-age") {
                return None;
            }
            let value = value.trim_ascii();
            let digits = value
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .unwrap_or(value);
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            Some(digits.parse().unwrap_or(u64::MAX))
        })
        .min()
        .unwrap_or(3600)
}

#[cfg(test)]
mod tests {
    use super::{
        CimdPolicy, CimdStore, MAX_BYTES, document, fetch, pinned_client, public, valid_addresses,
    };
    use crate::{
        ClientKind, ClientRecord, ManualClock, MemoryOAuthStore, OAuthError,
        redirect::NativeCallbacks,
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
            CimdPolicy::allowlist(["https://client.example/clients", "https://chatgpt.com/"])
                .unwrap();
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
        let second =
            policy.resolve_with(&store, &clock, ID, async |_, _| panic!("duplicate fetch"));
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
            std::pin::pin!(
                policy.resolve_with(&store, &clock, ID, async |_, _| panic!("late fetch"))
            );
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
        let waiting =
            policy.resolve_with(&store, &clock, ID, async |_, _| panic!("duplicate fetch"));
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
}
