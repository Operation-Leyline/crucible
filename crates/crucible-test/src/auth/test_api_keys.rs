use crucible_auth::test_support::InMemoryApiKeyStore;
use crucible_auth::{ApiKeyAuthenticator, ApiKeyRecord, ApiKeyState, AuthError, api_key_digest};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// API keys for a test: deterministic credentials with a prefix, held in
/// `crucible_auth`'s in-memory store, and an authenticator over them that
/// caches nothing, so a revocation takes effect on the next request.
///
/// Clones share one store and one sequence of keys.
#[derive(Clone)]
pub struct TestApiKeys {
    prefix: String,
    store: InMemoryApiKeyStore,
    issued: Arc<AtomicU64>,
}

impl std::fmt::Debug for TestApiKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TestApiKeys")
            .field("prefix", &self.prefix)
            .field("issued", &self.issued.load(Ordering::SeqCst))
            .finish_non_exhaustive()
    }
}

impl TestApiKeys {
    /// Keys start with `prefix` (`"key_"`), which must be nonempty printable
    /// ASCII without spaces, as `ApiKeyAuthenticator` requires.
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
            store: InMemoryApiKeyStore::new(),
            issued: Arc::new(AtomicU64::new(0)),
        }
    }

    /// A new active key for `key_id`, bound to `tenant`; returns the credential.
    pub fn issue(&self, key_id: impl Into<String>, tenant: impl Into<String>) -> String {
        self.issue_record(ApiKeyRecord::new(key_id, tenant, ApiKeyState::Active))
    }

    /// A new key holding `record` (a revoked, disabled or expiring one, or
    /// one with attributes); returns the credential.
    pub fn issue_record(&self, record: ApiKeyRecord) -> String {
        let credential = self.credential(&record.key_id);
        self.store.insert(&credential, record);
        credential
    }

    /// A well-formed credential with this prefix that no record holds.
    pub fn unknown(&self) -> String {
        self.credential("unknown")
    }

    fn credential(&self, key_id: &str) -> String {
        let n = self.issued.fetch_add(1, Ordering::SeqCst);
        let digest = api_key_digest(&format!("{}|{key_id}|{n}", self.prefix));
        format!("{}{}", self.prefix, &digest[..40])
    }

    /// Marks the key revoked; false when there is no such key.
    pub fn revoke(&self, credential: &str) -> bool {
        self.store.revoke(credential)
    }

    /// Deletes the key; false when there was no such key.
    pub fn remove(&self, credential: &str) -> bool {
        self.store.remove(credential)
    }

    /// While set, every lookup fails as an unavailable store would.
    pub fn set_unavailable(&self, unavailable: bool) {
        self.store.set_unavailable(unavailable);
    }

    /// Store lookups so far.
    pub fn lookups(&self) -> usize {
        self.store.lookups()
    }

    /// The store, shared with this handle.
    pub fn store(&self) -> InMemoryApiKeyStore {
        self.store.clone()
    }

    /// An `ApiKeyAuthenticator` over the store, with the valid-key and
    /// refusal caches off.
    pub fn authenticator(&self) -> Result<ApiKeyAuthenticator, AuthError> {
        ApiKeyAuthenticator::new(self.prefix.clone(), self.store.clone())?
            .valid_ttl(Duration::ZERO)
            .refusal_backoff(Duration::ZERO, Duration::ZERO)
    }
}
