use crate::{
    AccessTokenRecord, AuthCodeRecord, ClientRecord, ConsentTransaction, GrantRecord, OAuthError,
    RefreshTokenRecord,
};
use async_trait::async_trait;

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum OAuthStoreError {
    #[error("OAuth store unavailable")]
    Unavailable,
    #[error("OAuth store failure")]
    Internal,
}
impl From<OAuthStoreError> for OAuthError {
    fn from(error: OAuthStoreError) -> Self {
        match error {
            OAuthStoreError::Unavailable => Self::TemporarilyUnavailable,
            OAuthStoreError::Internal => Self::ServerError,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RotateOutcome {
    Rotated,
    /// The store revoked the family in the same transition that detected reuse.
    Conflict,
    NotFound,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RefreshLookup {
    /// Read-only, including when checking ownership for explicit revocation.
    Inspect,
    /// Atomically revoke the family on a spent token or stale grant pointer.
    Redeem,
}

pub type StoreResult<T> = Result<T, OAuthStoreError>;

#[async_trait]
pub trait DcrRateLimiter: Send + Sync {
    async fn allow(&self, key: &str) -> StoreResult<bool>;
}

/// Store one issuer per namespace. Use strongly consistent reads and
/// conditional inserts (never overwrite an existing key). TTL cleanup is
/// asynchronous, so every validity check uses an exclusive expiry boundary.
/// All token, transaction and code keys are SHA-256 digests in lowercase hex.
#[async_trait]
pub trait OAuthStore: Send + Sync + 'static {
    async fn put_client(&self, client: ClientRecord) -> StoreResult<()>;
    async fn get_client(&self, id: &str, now: u64) -> StoreResult<Option<ClientRecord>>;
    async fn put_transaction(&self, tx: ConsentTransaction) -> StoreResult<()>;
    async fn get_transaction(&self, hash: &str) -> StoreResult<Option<ConsentTransaction>>;
    /// Return true only for the winning decision on a live transaction.
    async fn delete_transaction(&self, hash: &str, now: u64) -> StoreResult<bool>;
    /// Atomically consume a live transaction and insert the code, or return false.
    async fn consume_transaction_and_put_code(
        &self,
        hash: &str,
        now: u64,
        code: AuthCodeRecord,
    ) -> StoreResult<bool>;
    /// Atomically delete and return the prior value, even when expired.
    async fn consume_auth_code(&self, hash: &str) -> StoreResult<Option<AuthCodeRecord>>;
    /// Insert all three records or none.
    async fn create_grant(
        &self,
        grant: GrantRecord,
        refresh: RefreshTokenRecord,
        access: AccessTokenRecord,
    ) -> StoreResult<()>;
    /// Retain spent tokens through grant expiry, even past their idle expiry.
    /// For Redeem, detect reuse before idle expiry checks and commit
    /// `refresh_token_reuse` revocation atomically with that detection.
    async fn lookup_refresh_token(
        &self,
        hash: &str,
        purpose: RefreshLookup,
    ) -> StoreResult<Option<(RefreshTokenRecord, GrantRecord)>>;
    /// Atomically mark the active, unexpired old token rotated, advance the
    /// matching live grant pointer and insert both replacements. A lost
    /// compare-and-swap must revoke the family with `refresh_token_reuse`
    /// in that same atomic transition and return Conflict. No follow-up
    /// write from the caller is required or guaranteed.
    async fn rotate_refresh_token(
        &self,
        old_hash: &str,
        now: u64,
        refresh: RefreshTokenRecord,
        access: AccessTokenRecord,
    ) -> StoreResult<RotateOutcome>;
    /// Return a pair only if both token and grant are live and unexpired.
    async fn lookup_active_access_token(
        &self,
        hash: &str,
        now: u64,
    ) -> StoreResult<Option<(AccessTokenRecord, GrantRecord)>>;
    /// Idempotently invalidate the entire family, including all access tokens.
    async fn revoke_grant(&self, id: &str, reason: &str) -> StoreResult<()>;
    async fn access_token_grant(&self, hash: &str) -> StoreResult<Option<GrantRecord>>;
}
