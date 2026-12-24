use crate::redirect::NativeCallbacks;
use http::StatusCode;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fmt};
use url::Url;

// Keep even attacker-controlled state and URLs out of debug logs.
macro_rules! redacted {
    ($($name:ident),+) => {$(
        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(concat!(stringify!($name), " [redacted]"))
            }
        }
    )+};
}
redacted!(
    ClientRecord,
    ConsentTransaction,
    AuthCodeRecord,
    GrantRecord,
    RefreshTokenRecord,
    AccessTokenRecord,
    Approval,
    DcrRegistrationRequest,
    DcrRegistrationResponse,
    AuthorizeRequest,
    AuthorizeStart,
    ConsentDecisionRedirect,
    TokenRequest,
    TokenResponse
);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum ClientKind {
    Dcr,
    Cimd,
}

/// Records stored before this field existed belong to clients that were
/// registered for both grants.
fn refresh_allowed() -> bool {
    true
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ClientRecord {
    pub client_id: String,
    pub kind: ClientKind,
    pub client_name: Option<String>,
    pub redirect_uris: Vec<String>,
    /// Whether the client registered the `refresh_token` grant.
    #[serde(default = "refresh_allowed")]
    pub refresh_allowed: bool,
    /// End of the client's authorization lifetime, not a metadata cache TTL.
    pub expires_at: u64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ConsentTransaction {
    pub tx_hash: String,
    pub client_id: String,
    pub client_expires_at: u64,
    pub client_name: Option<String>,
    /// Copied from the client, like its name, so later metadata changes
    /// cannot alter a decision in progress.
    #[serde(default = "refresh_allowed")]
    pub refresh_allowed: bool,
    pub redirect_uri: String,
    pub code_challenge: String,
    pub resource: String,
    pub scopes: BTreeSet<String>,
    pub state: Option<String>,
    pub expires_at: u64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Approval {
    pub subject: String,
    pub approved_scopes: BTreeSet<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct AuthCodeRecord {
    pub code_hash: String,
    pub client_id: String,
    pub client_expires_at: u64,
    #[serde(default = "refresh_allowed")]
    pub refresh_allowed: bool,
    pub redirect_uri: String,
    pub code_challenge: String,
    pub resource: String,
    pub approval: Approval,
    pub expires_at: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum GrantStatus {
    Active,
    Revoked,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct GrantRecord {
    pub grant_id: String,
    pub client_id: String,
    pub subject: String,
    pub resource: String,
    pub scopes: BTreeSet<String>,
    pub current_refresh_hash: String,
    pub max_expires_at: u64,
    pub status: GrantStatus,
    pub revocation_reason: Option<String>,
}

impl GrantRecord {
    pub fn active(&self, now: u64) -> bool {
        self.status == GrantStatus::Active && now < self.max_expires_at
    }

    pub fn current(&self, token: &RefreshTokenRecord) -> bool {
        token.status == RefreshTokenStatus::Active && self.current_refresh_hash == token.token_hash
    }

    pub fn revoke(&mut self, reason: &str) {
        self.status = GrantStatus::Revoked;
        self.revocation_reason.get_or_insert_with(|| reason.into());
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum RefreshTokenStatus {
    Active,
    Rotated,
    Revoked,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct RefreshTokenRecord {
    pub token_hash: String,
    pub grant_id: String,
    /// Idle deadline for redemption. Keep the record until the grant's
    /// max_expires_at so spent tokens still trigger reuse detection.
    pub expires_at: u64,
    pub status: RefreshTokenStatus,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct AccessTokenRecord {
    pub token_hash: String,
    pub grant_id: String,
    pub resource: String,
    pub scopes: BTreeSet<String>,
    pub expires_at: u64,
}

/// Durations are seconds. Absolute timestamps on records are Unix seconds.
#[derive(Clone, Debug)]
pub struct OAuthConfig {
    pub issuer: String,
    pub consent_url: Url,
    pub resources: BTreeSet<String>,
    pub scopes: BTreeSet<String>,
    pub transaction_ttl: u64,
    pub code_ttl: u64,
    pub access_ttl: u64,
    pub refresh_idle_ttl: u64,
    pub grant_ttl: u64,
    pub dcr: DcrPolicy,
    /// Private-use scheme callbacks, for registered clients and for clients
    /// known by a metadata URL.
    pub native_callbacks: NativeCallbacks,
}

impl OAuthConfig {
    /// Starts with empty allowlists. Configure resources and scopes before use.
    pub fn new(issuer: impl Into<String>, consent_url: Url) -> Self {
        Self {
            issuer: issuer.into(),
            consent_url,
            resources: BTreeSet::new(),
            scopes: BTreeSet::new(),
            transaction_ttl: 600,
            code_ttl: 60,
            access_ttl: 300,
            refresh_idle_ttl: 30 * 86400,
            grant_ttl: 90 * 86400,
            dcr: DcrPolicy::default(),
            native_callbacks: NativeCallbacks::default(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct DcrPolicy {
    pub max_redirect_uris: usize,
    pub max_client_name_chars: usize,
    pub client_ttl: u64,
}
impl Default for DcrPolicy {
    fn default() -> Self {
        Self {
            max_redirect_uris: 10,
            max_client_name_chars: 128,
            client_ttl: 90 * 86400,
        }
    }
}

#[derive(Clone, Deserialize, Default)]
pub struct DcrRegistrationRequest {
    pub client_name: Option<String>,
    pub redirect_uris: Vec<String>,
    pub token_endpoint_auth_method: Option<String>,
    pub grant_types: Option<Vec<String>>,
    pub response_types: Option<Vec<String>>,
}

#[derive(Clone, Serialize)]
pub struct DcrRegistrationResponse {
    pub client_id: String,
    pub client_id_issued_at: u64,
    pub client_name: Option<String>,
    pub redirect_uris: Vec<String>,
    pub token_endpoint_auth_method: &'static str,
    /// What was registered, which can be less than the client asked for.
    pub grant_types: Vec<&'static str>,
    pub response_types: [&'static str; 1],
}

#[derive(Clone, Deserialize)]
pub struct AuthorizeRequest {
    pub client_id: String,
    pub response_type: String,
    pub redirect_uri: String,
    pub code_challenge_method: String,
    pub code_challenge: String,
    pub resource: String,
    pub scope: String,
    pub state: Option<String>,
}

pub struct AuthorizeStart {
    pub tx_id: String,
    pub redirect_url: Url,
}

pub struct ConsentDecisionRedirect {
    pub redirect_url: Url,
}

#[derive(Clone, Deserialize)]
#[serde(tag = "grant_type", rename_all = "snake_case")]
pub enum TokenRequest {
    AuthorizationCode {
        code: String,
        client_id: String,
        /// Optional for OAuth 2.1. When supplied, the exact original URI is required.
        redirect_uri: Option<String>,
        code_verifier: String,
        resource: Option<String>,
    },
    RefreshToken {
        refresh_token: String,
        client_id: Option<String>,
        scope: Option<String>,
        resource: Option<String>,
    },
}

#[derive(Clone, Serialize)]
pub struct TokenResponse {
    pub token_type: &'static str,
    pub access_token: String,
    /// Absent for a client that did not register the `refresh_token` grant.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    /// Remaining access lifetime in seconds. At zero, use the returned
    /// refresh token immediately, even if this response was a rotation.
    pub expires_in: u64,
    pub scope: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum OAuthError {
    #[error("The request is invalid.")]
    InvalidRequest,
    #[error("The client is invalid.")]
    InvalidClient,
    #[error("Only authorization code responses are supported.")]
    UnsupportedResponseType,
    #[error("The grant type is unsupported.")]
    UnsupportedGrantType,
    #[error("The grant is invalid or expired.")]
    InvalidGrant,
    #[error("The requested scope is invalid.")]
    InvalidScope,
    #[error("The requested resource is invalid.")]
    InvalidTarget,
    #[error("The redirect URI is invalid.")]
    InvalidRedirectUri,
    #[error("The client metadata is invalid.")]
    InvalidClientMetadata,
    #[error("Too many registration requests.")]
    RateLimited,
    #[error("The service is temporarily unavailable.")]
    TemporarilyUnavailable,
    #[error("The server could not process the request.")]
    ServerError,
}
impl OAuthError {
    pub fn code(self) -> &'static str {
        match self {
            Self::InvalidRequest => "invalid_request",
            Self::InvalidClient => "invalid_client",
            Self::UnsupportedResponseType => "unsupported_response_type",
            Self::UnsupportedGrantType => "unsupported_grant_type",
            Self::InvalidGrant => "invalid_grant",
            Self::InvalidScope => "invalid_scope",
            Self::InvalidTarget => "invalid_target",
            Self::InvalidRedirectUri => "invalid_redirect_uri",
            Self::InvalidClientMetadata => "invalid_client_metadata",
            Self::RateLimited | Self::TemporarilyUnavailable => "temporarily_unavailable",
            Self::ServerError => "server_error",
        }
    }
    pub fn status(self) -> StatusCode {
        match self {
            Self::RateLimited => StatusCode::TOO_MANY_REQUESTS,
            Self::TemporarilyUnavailable => StatusCode::SERVICE_UNAVAILABLE,
            Self::ServerError => StatusCode::INTERNAL_SERVER_ERROR,
            _ => StatusCode::BAD_REQUEST,
        }
    }
}
