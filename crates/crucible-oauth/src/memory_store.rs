use crate::{
    AccessTokenRecord, AuthCodeRecord, ClientRecord, ConsentTransaction, GrantRecord, OAuthStore,
    OAuthStoreError, RefreshLookup, RefreshTokenRecord, RefreshTokenStatus, RotateOutcome,
    StoreResult,
};
use async_trait::async_trait;
use std::{
    collections::{HashMap, hash_map::Entry},
    sync::{Mutex, MutexGuard},
};

/// Single-process reference implementation for tests and local development.
/// Keeps history until dropped. Production stores should garbage collect
/// spent refresh tokens only after their family's absolute expiry.
#[derive(Default)]
pub struct MemoryOAuthStore(Mutex<Records>);

#[derive(Default)]
struct Records {
    #[cfg(all(feature = "cimd", not(target_arch = "wasm32")))]
    cimd: HashMap<String, crate::CimdEntry>,
    clients: HashMap<String, ClientRecord>,
    transactions: HashMap<String, ConsentTransaction>,
    codes: HashMap<String, AuthCodeRecord>,
    grants: HashMap<String, GrantRecord>,
    refresh: HashMap<String, RefreshTokenRecord>,
    access: HashMap<String, AccessTokenRecord>,
}

impl MemoryOAuthStore {
    fn lock(&self) -> StoreResult<MutexGuard<'_, Records>> {
        self.0.lock().map_err(|_| OAuthStoreError::Unavailable)
    }
}

impl Records {
    fn check_tokens(
        &self,
        refresh: &RefreshTokenRecord,
        access: &AccessTokenRecord,
    ) -> StoreResult<()> {
        if refresh.grant_id != access.grant_id
            || self.refresh.contains_key(&refresh.token_hash)
            || self.access.contains_key(&access.token_hash)
        {
            return Err(OAuthStoreError::Internal);
        }
        Ok(())
    }
    fn insert_tokens(&mut self, refresh: RefreshTokenRecord, access: AccessTokenRecord) {
        self.refresh.insert(refresh.token_hash.clone(), refresh);
        self.access.insert(access.token_hash.clone(), access);
    }
}

fn insert<T>(map: &mut HashMap<String, T>, key: String, value: T) -> StoreResult<()> {
    match map.entry(key) {
        Entry::Vacant(e) => {
            e.insert(value);
            Ok(())
        }
        Entry::Occupied(_) => Err(OAuthStoreError::Internal),
    }
}

#[async_trait]
impl OAuthStore for MemoryOAuthStore {
    async fn put_client(&self, client: ClientRecord) -> StoreResult<()> {
        insert(&mut self.lock()?.clients, client.client_id.clone(), client)
    }
    async fn get_client(&self, id: &str, now: u64) -> StoreResult<Option<ClientRecord>> {
        Ok(self
            .lock()?
            .clients
            .get(id)
            .filter(|c| now < c.expires_at)
            .cloned())
    }
    async fn put_transaction(&self, tx: ConsentTransaction) -> StoreResult<()> {
        insert(&mut self.lock()?.transactions, tx.tx_hash.clone(), tx)
    }
    async fn get_transaction(&self, hash: &str) -> StoreResult<Option<ConsentTransaction>> {
        Ok(self.lock()?.transactions.get(hash).cloned())
    }
    async fn delete_transaction(&self, hash: &str, now: u64) -> StoreResult<bool> {
        Ok(self
            .lock()?
            .transactions
            .remove(hash)
            .is_some_and(|tx| now < tx.expires_at))
    }
    async fn consume_transaction_and_put_code(
        &self,
        hash: &str,
        now: u64,
        code: AuthCodeRecord,
    ) -> StoreResult<bool> {
        let mut db = self.lock()?;
        if !db
            .transactions
            .get(hash)
            .is_some_and(|tx| now < tx.expires_at)
        {
            return Ok(false);
        }
        insert(&mut db.codes, code.code_hash.clone(), code)?;
        db.transactions.remove(hash);
        Ok(true)
    }
    async fn consume_auth_code(&self, hash: &str) -> StoreResult<Option<AuthCodeRecord>> {
        Ok(self.lock()?.codes.remove(hash))
    }
    async fn create_grant(
        &self,
        grant: GrantRecord,
        refresh: RefreshTokenRecord,
        access: AccessTokenRecord,
    ) -> StoreResult<()> {
        let mut db = self.lock()?;
        db.check_tokens(&refresh, &access)?;
        if grant.grant_id != refresh.grant_id || grant.current_refresh_hash != refresh.token_hash {
            return Err(OAuthStoreError::Internal);
        }
        insert(&mut db.grants, grant.grant_id.clone(), grant)?;
        db.insert_tokens(refresh, access);
        Ok(())
    }
    async fn lookup_refresh_token(
        &self,
        hash: &str,
        purpose: RefreshLookup,
    ) -> StoreResult<Option<(RefreshTokenRecord, GrantRecord)>> {
        let mut db = self.lock()?;
        let Records {
            refresh, grants, ..
        } = &mut *db;
        let Some(token) = refresh.get(hash) else {
            return Ok(None);
        };
        let Some(grant) = grants.get_mut(&token.grant_id) else {
            return Ok(None);
        };
        if purpose == RefreshLookup::Redeem && !grant.current(token) {
            grant.revoke("refresh_token_reuse");
        }
        Ok(Some((token.clone(), grant.clone())))
    }
    async fn rotate_refresh_token(
        &self,
        old_hash: &str,
        now: u64,
        refresh: RefreshTokenRecord,
        access: AccessTokenRecord,
    ) -> StoreResult<RotateOutcome> {
        let mut db = self.lock()?;
        db.check_tokens(&refresh, &access)?;
        let Records {
            refresh: tokens,
            grants,
            ..
        } = &mut *db;
        let Some(old) = tokens.get_mut(old_hash) else {
            return Ok(RotateOutcome::NotFound);
        };
        let Some(grant) = grants.get_mut(&old.grant_id) else {
            return Ok(RotateOutcome::NotFound);
        };
        if !grant.current(old)
            || now >= old.expires_at
            || !grant.active(now)
            || old.grant_id != refresh.grant_id
        {
            grant.revoke("refresh_token_reuse");
            return Ok(RotateOutcome::Conflict);
        }
        old.status = RefreshTokenStatus::Rotated;
        grant.current_refresh_hash = refresh.token_hash.clone();
        db.insert_tokens(refresh, access);
        Ok(RotateOutcome::Rotated)
    }
    async fn lookup_active_access_token(
        &self,
        hash: &str,
        now: u64,
    ) -> StoreResult<Option<(AccessTokenRecord, GrantRecord)>> {
        let db = self.lock()?;
        let Some(access) = db.access.get(hash).filter(|at| now < at.expires_at) else {
            return Ok(None);
        };
        Ok(db
            .grants
            .get(&access.grant_id)
            .filter(|g| g.active(now))
            .map(|g| (access.clone(), g.clone())))
    }
    async fn revoke_grant(&self, id: &str, reason: &str) -> StoreResult<()> {
        let mut db = self.lock()?;
        if let Some(grant) = db.grants.get_mut(id) {
            grant.revoke(reason);
        }
        Ok(())
    }
    async fn access_token_grant(&self, hash: &str) -> StoreResult<Option<GrantRecord>> {
        let db = self.lock()?;
        Ok(db
            .access
            .get(hash)
            .and_then(|at| db.grants.get(&at.grant_id))
            .cloned())
    }
}

#[cfg(all(feature = "cimd", not(target_arch = "wasm32")))]
#[async_trait]
impl crate::CimdStore for MemoryOAuthStore {
    async fn get_cimd(&self, id: &str) -> StoreResult<Option<crate::CimdEntry>> {
        Ok(self.lock()?.cimd.get(id).cloned())
    }
    async fn put_cimd(
        &self,
        id: &str,
        now: u64,
        entry: crate::CimdEntry,
    ) -> StoreResult<crate::CimdEntry> {
        let mut db = self.lock()?;
        if let Some(winner) = db.cimd.get(id)
            && now < winner.fresh_until
            && (winner.client.is_some() || entry.client.is_none())
        {
            return Ok(winner.clone());
        }
        // Bound the local development cache even for unique, failing URLs.
        const CAPACITY: usize = 1024;
        if db.cimd.len() >= CAPACITY && !db.cimd.contains_key(id) {
            db.cimd.retain(|_, e| now < e.fresh_until);
            if db.cimd.len() >= CAPACITY
                && let Some(key) = db
                    .cimd
                    .iter()
                    .min_by_key(|(_, e)| e.fresh_until)
                    .map(|(key, _)| key.clone())
            {
                db.cimd.remove(&key);
            }
        }
        db.cimd.insert(id.to_owned(), entry.clone());
        Ok(entry)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::MemoryOAuthStore;
    use crate::{
        Approval, Clock, ConsentTransaction, GrantStatus, ManualClock, OAuthConfig, OAuthCore,
        OAuthError, OAuthStore, TokenRequest, crypto,
    };
    use futures_executor::block_on;
    use std::sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    };

    // Advance between inspection and commit, or between minting and delivery.
    struct StepClock(AtomicU64, u64);
    impl Clock for StepClock {
        fn now(&self) -> u64 {
            self.0.fetch_add(self.1, Ordering::Relaxed)
        }
    }

    fn config() -> OAuthConfig {
        OAuthConfig::new(
            "https://issuer.example",
            "https://console.example/".parse().unwrap(),
        )
    }

    async fn pending(store: &MemoryOAuthStore) -> (String, Approval) {
        let id = crypto::generate(crypto::TRANSACTION).unwrap();
        let approval = Approval {
            subject: "user".into(),
            approved_scopes: ["read".to_owned()].into(),
        };
        store
            .put_transaction(ConsentTransaction {
                tx_hash: crypto::sha256_hex(&id),
                client_id: "client".into(),
                client_name: None,
                refresh_allowed: true,
                client_expires_at: 1000,
                redirect_uri: "https://client.example/callback".into(),
                code_challenge: "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM".into(),
                resource: "https://api.example/".into(),
                scopes: approval.approved_scopes.clone(),
                state: None,
                expires_at: 101,
            })
            .await
            .unwrap();
        (id, approval)
    }

    #[test]
    fn consent_live_at_inspection_expires_before_approval_or_denial_commits() {
        block_on(async {
            for approve in [true, false] {
                let store = Arc::new(MemoryOAuthStore::default());
                let (id, approval) = pending(&store).await;
                let core = OAuthCore::new(store.clone(), config())
                    .with_clock(Arc::new(StepClock(AtomicU64::new(100), 1)));
                let decision = if approve {
                    core.approve_transaction(&id, approval).await
                } else {
                    core.deny_transaction(&id).await
                };
                assert_eq!(decision.unwrap_err(), OAuthError::InvalidRequest);
                assert!(store.lock().unwrap().codes.is_empty());
            }
        })
    }

    #[test]
    fn refresh_or_grant_expiry_during_write_retires_the_committed_family() {
        block_on(async {
            for (idle, lifetime) in [(3, 900), (900, 3)] {
                for rotate in [false, true] {
                    let store = Arc::new(MemoryOAuthStore::default());
                    let mut cfg = config();
                    cfg.refresh_idle_ttl = idle;
                    cfg.grant_ttl = lifetime;
                    cfg.access_ttl = 300;
                    let core = OAuthCore::new(store.clone(), cfg.clone())
                        .with_clock(Arc::new(ManualClock::new(100)));
                    let delayed = OAuthCore::new(store.clone(), cfg)
                        .with_clock(Arc::new(StepClock(AtomicU64::new(100), 3)));
                    let (id, approval) = pending(&store).await;
                    let redirect = core.approve_transaction(&id, approval).await.unwrap();
                    let code = redirect
                        .redirect_url
                        .query_pairs()
                        .find(|(k, _)| k == "code")
                        .unwrap()
                        .1
                        .into_owned();
                    let request = TokenRequest::AuthorizationCode {
                        code,
                        client_id: "client".into(),
                        redirect_uri: None,
                        code_verifier: "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk".into(),
                        resource: None,
                    };
                    let result = if rotate {
                        let tokens = core.exchange_code(request).await.unwrap();
                        delayed
                            .refresh_token(TokenRequest::RefreshToken {
                                refresh_token: tokens.refresh_token.unwrap(),
                                client_id: None,
                                scope: None,
                                resource: None,
                            })
                            .await
                    } else {
                        delayed.exchange_code(request).await
                    };
                    assert_eq!(result.unwrap_err(), OAuthError::InvalidGrant);
                    let db = store.lock().unwrap();
                    assert_eq!(db.refresh.len(), if rotate { 2 } else { 1 });
                    assert_eq!(db.grants.len(), 1);
                    let grant = db.grants.values().next().unwrap();
                    assert_eq!(grant.status, GrantStatus::Revoked);
                    assert_eq!(
                        grant.revocation_reason.as_deref(),
                        Some("expired_during_issuance")
                    );
                }
            }
        })
    }

    #[cfg(all(feature = "cimd", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn local_cache_evicts_at_capacity_and_reclaims_stale_entries() {
        use crate::{CimdEntry, CimdStore};
        let store = MemoryOAuthStore::default();
        for i in 0..1025 {
            store
                .put_cimd(
                    &i.to_string(),
                    0,
                    CimdEntry {
                        client: None,
                        fresh_until: 60 + i,
                    },
                )
                .await
                .unwrap();
        }
        assert_eq!(store.lock().unwrap().cimd.len(), 1024);
        assert!(store.get_cimd("0").await.unwrap().is_none());
        store
            .put_cimd(
                "new",
                2000,
                CimdEntry {
                    client: None,
                    fresh_until: 2060,
                },
            )
            .await
            .unwrap();
        assert_eq!(store.lock().unwrap().cimd.len(), 1);
    }

    // A poisoned lock makes even a single unexpected read observable.
    pub(crate) fn unavailable() -> Arc<MemoryOAuthStore> {
        let store = Arc::new(MemoryOAuthStore::default());
        poison(&store);
        store
    }

    pub(crate) fn poison(store: &MemoryOAuthStore) {
        let _ = std::panic::catch_unwind(|| {
            let _guard = store.0.lock().unwrap();
            panic!("simulate store failure");
        });
    }

    #[test]
    fn reject_wrong_token_types_before_storage_and_surface_revocation_outages() {
        block_on(async {
            let config = OAuthConfig::new(
                "https://issuer.example",
                "https://console.example/".parse().unwrap(),
            );
            let core = OAuthCore::new(unavailable(), config);
            let code = crypto::generate(crypto::CODE).unwrap();
            assert_eq!(
                core.inspect_transaction(&code).await.unwrap_err(),
                OAuthError::InvalidRequest
            );
            core.revoke(&code, None).await.unwrap();
            for prefix in [crypto::ACCESS, crypto::REFRESH] {
                let token = crypto::generate(prefix).unwrap();
                assert_eq!(core.revoke(&token, None).await.unwrap_err().status(), 503);
            }
        })
    }

    #[cfg(all(feature = "auth", not(target_arch = "wasm32")))]
    #[test]
    fn malformed_access_tokens_never_hit_the_store() {
        use crate::{
            AccessTokenRecord, GrantAuthorizer, GrantCheck, GrantRecord, OAuthTokenVerifier,
        };
        use crucible_auth::{AuthenticateResult, BearerTokenVerifier};
        struct Never;
        #[async_trait::async_trait]
        impl GrantAuthorizer for Never {
            async fn check_grant(
                &self,
                _: &GrantRecord,
                _: &AccessTokenRecord,
                _: &http::request::Parts,
            ) -> GrantCheck {
                unreachable!()
            }
        }
        block_on(async {
            let verifier = OAuthTokenVerifier::new(unavailable(), Never);
            let parts = http::Request::new(()).into_parts().0;
            for bad in [
                crypto::generate(crypto::REFRESH).unwrap(),
                format!("oat_{}", "x".repeat(253)),
                String::new(),
            ] {
                assert!(matches!(
                    verifier.verify(&bad, "resource", &parts).await,
                    AuthenticateResult::Refused
                ));
            }
            let valid = crypto::generate(crypto::ACCESS).unwrap();
            assert!(matches!(
                verifier.verify(&valid, "resource", &parts).await,
                AuthenticateResult::Unavailable(_)
            ));
        })
    }
}
