use crate::{
    AccessTokenRecord, Approval, AuthCodeRecord, AuthorizeRequest, AuthorizeStart, ClientKind,
    ClientRecord, Clock, ConsentDecisionRedirect, ConsentTransaction, DcrRateLimiter,
    DcrRegistrationRequest, DcrRegistrationResponse, GrantRecord, GrantStatus, OAuthConfig,
    OAuthError, OAuthStore, RefreshLookup, RefreshTokenRecord, RefreshTokenStatus, RotateOutcome,
    SystemClock, TokenRequest, TokenResponse, crypto, redirect::NativeCallbacks,
};
use std::{collections::BTreeSet, sync::Arc};
use url::Url;

type Result<T> = std::result::Result<T, OAuthError>;

/// Public-client authorization code flow with mandatory S256 and single-use
/// refresh tokens. Share the store and clock with the resource verifier.
pub struct OAuthCore<S> {
    pub(crate) store: Arc<S>,
    pub(crate) config: OAuthConfig,
    pub(crate) clock: Arc<dyn Clock>,
    limiter: Option<Arc<dyn DcrRateLimiter>>,
}

impl<S: OAuthStore> OAuthCore<S> {
    pub fn new(store: Arc<S>, config: OAuthConfig) -> Self {
        Self {
            store,
            config,
            clock: Arc::new(SystemClock),
            limiter: None,
        }
    }
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }
    pub fn with_rate_limiter(mut self, limiter: Arc<dyn DcrRateLimiter>) -> Self {
        self.limiter = Some(limiter);
        self
    }

    /// Register the supported part of what the client asked for. The response
    /// states the result ([RFC 7591 section 3.2.1](https://www.rfc-editor.org/rfc/rfc7591#section-3.2.1)).
    /// Omitted grant types mean `authorization_code` alone, as in section 2.
    pub async fn register_dcr(
        &self,
        req: DcrRegistrationRequest,
        rate_limit_key: &str,
    ) -> Result<DcrRegistrationResponse> {
        if let Some(limiter) = &self.limiter
            && !limiter.allow(rate_limit_key).await?
        {
            return Err(OAuthError::RateLimited);
        }
        let policy = &self.config.dcr;
        req.validate(policy, &self.config.native_callbacks)?;
        let refresh_allowed = req.refresh_allowed();
        let client_id = crypto::generate(crypto::CLIENT)?;
        let now = self.clock.now();
        self.store
            .put_client(ClientRecord {
                client_id: client_id.clone(),
                kind: ClientKind::Dcr,
                client_name: req.client_name.clone(),
                redirect_uris: req.redirect_uris.clone(),
                refresh_allowed,
                expires_at: now.saturating_add(policy.client_ttl),
            })
            .await?;
        Ok(DcrRegistrationResponse {
            client_id,
            client_id_issued_at: now,
            client_name: req.client_name,
            redirect_uris: req.redirect_uris,
            token_endpoint_auth_method: "none",
            grant_types: if refresh_allowed {
                vec!["authorization_code", "refresh_token"]
            } else {
                vec!["authorization_code"]
            },
            response_types: ["code"],
        })
    }

    /// The caller resolves the client from a trusted store or validated metadata.
    pub async fn authorize_start(
        &self,
        client: &ClientRecord,
        req: AuthorizeRequest,
    ) -> Result<AuthorizeStart> {
        let now = self.clock.now();
        client.validate_callback(
            &req.client_id,
            &req.redirect_uri,
            now,
            &self.config.native_callbacks,
        )?;
        if req.response_type != "code" {
            return Err(OAuthError::UnsupportedResponseType);
        }
        if req.code_challenge_method != "S256"
            || !crypto::valid_challenge(&req.code_challenge)
            || req.state.as_ref().is_some_and(|s| s.len() > 1024)
        {
            return Err(OAuthError::InvalidRequest);
        }
        if !self.config.resources.contains(&req.resource) {
            return Err(OAuthError::InvalidTarget);
        }
        let scopes = parse_scopes(&req.scope, &self.config.scopes)?;
        let tx_id = crypto::generate(crypto::TRANSACTION)?;
        let mut redirect_url = self.config.consent_url.clone();
        redirect_url.query_pairs_mut().append_pair("tx", &tx_id);
        self.store
            .put_transaction(ConsentTransaction {
                tx_hash: crypto::sha256_hex(&tx_id),
                client_id: req.client_id,
                client_expires_at: client.expires_at,
                client_name: client.client_name.clone(),
                refresh_allowed: client.refresh_allowed,
                redirect_uri: req.redirect_uri,
                code_challenge: req.code_challenge,
                resource: req.resource,
                scopes,
                state: req.state,
                expires_at: now
                    .saturating_add(self.config.transaction_ttl)
                    .min(client.expires_at),
            })
            .await?;
        Ok(AuthorizeStart {
            tx_id,
            redirect_url,
        })
    }

    pub async fn inspect_transaction(&self, tx_id: &str) -> Result<ConsentTransaction> {
        if !crypto::valid_token(tx_id, crypto::TRANSACTION) {
            return Err(OAuthError::InvalidRequest);
        }
        self.store
            .get_transaction(&crypto::sha256_hex(tx_id))
            .await?
            .filter(|tx| self.clock.now() < tx.expires_at)
            .ok_or(OAuthError::InvalidRequest)
    }

    /// Only the first approval or denial can complete a pending transaction.
    /// Bind the subject to the console session before constructing `approval`.
    pub async fn approve_transaction(
        &self,
        tx_id: &str,
        approval: Approval,
    ) -> Result<ConsentDecisionRedirect> {
        let tx = self.inspect_transaction(tx_id).await?;
        if approval.subject.is_empty() {
            return Err(OAuthError::InvalidRequest);
        }
        if approval.approved_scopes.is_empty() || !approval.approved_scopes.is_subset(&tx.scopes) {
            return Err(OAuthError::InvalidScope);
        }
        let code = crypto::generate(crypto::CODE)?;
        let redirect = self.decision(&tx, "code", &code)?;
        let now = self.clock.now();
        let record = AuthCodeRecord {
            code_hash: crypto::sha256_hex(&code),
            client_id: tx.client_id,
            client_expires_at: tx.client_expires_at,
            refresh_allowed: tx.refresh_allowed,
            redirect_uri: tx.redirect_uri,
            code_challenge: tx.code_challenge,
            resource: tx.resource,
            approval,
            expires_at: now
                .saturating_add(self.config.code_ttl)
                .min(tx.client_expires_at),
        };
        if !self
            .store
            .consume_transaction_and_put_code(&tx.tx_hash, now, record)
            .await?
        {
            return Err(OAuthError::InvalidRequest);
        }
        Ok(redirect)
    }

    pub async fn deny_transaction(&self, tx_id: &str) -> Result<ConsentDecisionRedirect> {
        let tx = self.inspect_transaction(tx_id).await?;
        if !self
            .store
            .delete_transaction(&tx.tx_hash, self.clock.now())
            .await?
        {
            return Err(OAuthError::InvalidRequest);
        }
        self.decision(&tx, "error", "access_denied")
    }

    fn decision(
        &self,
        tx: &ConsentTransaction,
        key: &str,
        value: &str,
    ) -> Result<ConsentDecisionRedirect> {
        // An entry can leave the native allowlist while a person decides.
        if !self.config.native_callbacks.permits(&tx.redirect_uri) {
            return Err(OAuthError::InvalidRedirectUri);
        }
        let mut redirect_url = Url::parse(&tx.redirect_uri).map_err(|_| OAuthError::ServerError)?;
        let mut query = redirect_url.query_pairs_mut();
        query.append_pair(key, value);
        if let Some(state) = &tx.state {
            query.append_pair("state", state);
        }
        query.append_pair("iss", &self.config.issuer);
        drop(query);
        Ok(ConsentDecisionRedirect { redirect_url })
    }

    /// Consume a code once. A binding failure requires a new authorization.
    pub async fn exchange_code(&self, req: TokenRequest) -> Result<TokenResponse> {
        let TokenRequest::AuthorizationCode {
            code,
            client_id,
            redirect_uri,
            code_verifier,
            resource,
        } = req
        else {
            return Err(OAuthError::UnsupportedGrantType);
        };
        if !crypto::valid_token(&code, crypto::CODE) {
            return Err(OAuthError::InvalidGrant);
        }
        // Burn on every attempt, including a bad verifier or mismatched binding.
        let record = self
            .store
            .consume_auth_code(&crypto::sha256_hex(&code))
            .await?
            .ok_or(OAuthError::InvalidGrant)?;
        let now = self.clock.now();
        if now >= record.expires_at
            || client_id != record.client_id
            || redirect_uri.is_some_and(|uri| uri != record.redirect_uri)
            || !self.config.native_callbacks.permits(&record.redirect_uri)
            || resource.is_some_and(|r| r != record.resource)
            || !crypto::verify_pkce(&code_verifier, &record.code_challenge)
        {
            return Err(OAuthError::InvalidGrant);
        }
        // Without refresh the grant is over once its access token expires.
        let lifetime = if record.refresh_allowed {
            self.config.grant_ttl
        } else {
            self.config.access_ttl
        };
        let mut grant = GrantRecord {
            grant_id: crypto::generate(crypto::GRANT)?,
            client_id,
            subject: record.approval.subject,
            scopes: record.approval.approved_scopes,
            resource: record.resource,
            status: GrantStatus::Active,
            revocation_reason: None,
            current_refresh_hash: String::new(),
            max_expires_at: now.saturating_add(lifetime).min(record.client_expires_at),
        };
        let (refresh, access, mut response) = self.mint(&grant, grant.scopes.clone(), now)?;
        if !record.refresh_allowed {
            // Stores insert the grant with both tokens. Drop the only copy of
            // this secret, which leaves a digest that nobody can redeem.
            response.refresh_token = None;
        }
        grant.current_refresh_hash = refresh.token_hash.clone();
        let deadlines = (access.expires_at, refresh.expires_at);
        let grant_id = grant.grant_id.clone();
        self.store.create_grant(grant, refresh, access).await?;
        self.issued(&grant_id, response, deadlines).await
    }

    /// A second use, even a concurrent retry, revokes the entire token family.
    pub async fn refresh_token(&self, req: TokenRequest) -> Result<TokenResponse> {
        let TokenRequest::RefreshToken {
            refresh_token,
            client_id,
            scope,
            resource,
        } = req
        else {
            return Err(OAuthError::UnsupportedGrantType);
        };
        if !crypto::valid_token(&refresh_token, crypto::REFRESH) {
            return Err(OAuthError::InvalidGrant);
        }
        let hash = crypto::sha256_hex(&refresh_token);
        let (old, grant) = self
            .store
            .lookup_refresh_token(&hash, RefreshLookup::Redeem)
            .await?
            .ok_or(OAuthError::InvalidGrant)?;
        let now = self.clock.now();
        if !grant.current(&old)
            || !grant.active(now)
            || now >= old.expires_at
            || client_id.is_some_and(|id| id != grant.client_id)
            || resource.is_some_and(|r| r != grant.resource)
        {
            return Err(OAuthError::InvalidGrant);
        }
        // RFC 6749 §6 narrows this access token only. The replacement
        // refresh token retains the originally approved grant scopes.
        let scopes = match scope {
            Some(s) => parse_scopes(&s, &grant.scopes)?,
            None => grant.scopes.clone(),
        };
        let (refresh, access, response) = self.mint(&grant, scopes, now)?;
        let deadlines = (access.expires_at, refresh.expires_at);
        match self
            .store
            .rotate_refresh_token(&hash, now, refresh, access)
            .await?
        {
            RotateOutcome::Rotated => self.issued(&grant.grant_id, response, deadlines).await,
            RotateOutcome::Conflict | RotateOutcome::NotFound => Err(OAuthError::InvalidGrant),
        }
    }

    async fn issued(
        &self,
        grant_id: &str,
        mut response: TokenResponse,
        (access, refresh): (u64, u64),
    ) -> Result<TokenResponse> {
        let now = self.clock.now();
        // mint caps the refresh deadline at grant expiry. If neither can
        // sustain the session, retire the committed family even on exchange.
        if now >= refresh {
            let _ = self
                .store
                .revoke_grant(grant_id, "expired_during_issuance")
                .await;
            return Err(OAuthError::InvalidGrant);
        }
        // The old refresh token is already spent. Deliver its live successor
        // even if the client must immediately request a fresh access token.
        response.expires_in = access.saturating_sub(now);
        Ok(response)
    }

    fn mint(
        &self,
        grant: &GrantRecord,
        scopes: BTreeSet<String>,
        now: u64,
    ) -> Result<(RefreshTokenRecord, AccessTokenRecord, TokenResponse)> {
        let expiry = |ttl| now.saturating_add(ttl).min(grant.max_expires_at);
        let refresh_token = crypto::generate(crypto::REFRESH)?;
        let token_hash = crypto::sha256_hex(&refresh_token);
        let response = TokenResponse {
            token_type: "Bearer",
            access_token: crypto::generate(crypto::ACCESS)?,
            refresh_token: Some(refresh_token),
            expires_in: 0, // Filled by issued() after the write commits.
            scope: scopes.iter().cloned().collect::<Vec<_>>().join(" "),
        };
        let refresh = RefreshTokenRecord {
            token_hash,
            grant_id: grant.grant_id.clone(),
            status: RefreshTokenStatus::Active,
            expires_at: expiry(self.config.refresh_idle_ttl),
        };
        let access = AccessTokenRecord {
            token_hash: crypto::sha256_hex(&response.access_token),
            grant_id: grant.grant_id.clone(),
            resource: grant.resource.clone(),
            scopes,
            expires_at: expiry(self.config.access_ttl),
        };
        Ok((refresh, access, response))
    }

    /// Revoke a family by either token type without disclosing its existence.
    pub async fn revoke(&self, token: &str, client_id: Option<&str>) -> Result<()> {
        let grant = if crypto::valid_token(token, crypto::REFRESH) {
            self.store
                .lookup_refresh_token(&crypto::sha256_hex(token), RefreshLookup::Inspect)
                .await?
                .map(|(_, g)| g)
        } else if crypto::valid_token(token, crypto::ACCESS) {
            self.store
                .access_token_grant(&crypto::sha256_hex(token))
                .await?
        } else {
            None
        };
        if let Some(grant) = grant
            && client_id.is_none_or(|id| id == grant.client_id)
        {
            self.store.revoke_grant(&grant.grant_id, "revoked").await?;
        }
        Ok(())
    }
}

fn parse_scopes(scope: &str, allowed: &BTreeSet<String>) -> Result<BTreeSet<String>> {
    // Count repetitions too, before any allowlist work or allocation.
    const MAX_BYTES: usize = 4096;
    const MAX_TOKENS: usize = 64;
    if scope.len() > MAX_BYTES || scope.split(' ').nth(MAX_TOKENS).is_some() {
        return Err(OAuthError::InvalidScope);
    }
    let names: BTreeSet<_> = scope.split(' ').collect();
    for &s in &names {
        if s.is_empty()
            || !s
                .bytes()
                .all(|b| matches!(b, 0x21 | 0x23..=0x5b | 0x5d..=0x7e))
            || !allowed.contains(s)
        {
            return Err(OAuthError::InvalidScope);
        }
    }
    Ok(names.into_iter().map(str::to_owned).collect())
}

fn lists(values: &Option<Vec<String>>, name: &str) -> bool {
    values.iter().flatten().any(|v| v == name)
}

impl DcrRegistrationRequest {
    pub(crate) fn refresh_allowed(&self) -> bool {
        lists(&self.grant_types, "refresh_token")
    }

    /// Reject metadata this server cannot serve. Ignore extra grant and
    /// response types, which are never registered or honored.
    pub(crate) fn validate(
        &self,
        policy: &crate::DcrPolicy,
        native: &NativeCallbacks,
    ) -> Result<()> {
        if self
            .token_endpoint_auth_method
            .as_deref()
            .is_some_and(|m| m != "none")
            || self.client_name.as_ref().is_some_and(|n| {
                n.chars().count() > policy.max_client_name_chars || n.chars().any(char::is_control)
            })
            || (self.response_types.is_some() && !lists(&self.response_types, "code"))
            || (self.grant_types.is_some() && !lists(&self.grant_types, "authorization_code"))
        {
            return Err(OAuthError::InvalidClientMetadata);
        }
        if self.redirect_uris.is_empty()
            || self.redirect_uris.len() > policy.max_redirect_uris
            || !self.redirect_uris.iter().all(|u| native.permits(u))
        {
            return Err(OAuthError::InvalidRedirectUri);
        }
        Ok(())
    }
}

impl ClientRecord {
    pub(crate) fn validate_callback(
        &self,
        id: &str,
        callback: &str,
        now: u64,
        native: &NativeCallbacks,
    ) -> Result<()> {
        if id.is_empty() || id != self.client_id || now >= self.expires_at {
            return Err(OAuthError::InvalidClient);
        }
        if !self
            .redirect_uris
            .iter()
            .any(|uri| native.matches(uri, callback))
        {
            return Err(OAuthError::InvalidRedirectUri);
        }
        Ok(())
    }
}
