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
mod tests;
