use serde_json::{Map, Value};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// A JWT's claims, built one at a time. [`TestIssuer::claims`](super::TestIssuer::claims)
/// starts one with `iss`, `sub`, `aud`, `iat` and `exp` already right.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Claims(Map<String, Value>);

impl Claims {
    /// No claims at all.
    pub fn new() -> Self {
        Self::default()
    }

    pub fn issuer(self, issuer: impl Into<String>) -> Self {
        self.claim("iss", issuer.into())
    }

    pub fn subject(self, subject: impl Into<String>) -> Self {
        self.claim("sub", subject.into())
    }

    /// One audience, as a string.
    pub fn audience(self, audience: impl Into<String>) -> Self {
        self.claim("aud", audience.into())
    }

    /// Several audiences, as an array.
    pub fn audiences<S: Into<String>>(self, audiences: impl IntoIterator<Item = S>) -> Self {
        let audiences: Vec<Value> = audiences
            .into_iter()
            .map(|a| Value::from(a.into()))
            .collect();
        self.claim("aud", audiences)
    }

    pub fn client_id(self, client: impl Into<String>) -> Self {
        self.claim("client_id", client.into())
    }

    /// A `tenant` claim. `crucible_auth` never binds a token caller to a
    /// tenant from a claim (`Principal::tenant` comes from a credential
    /// store); a service that reads one does so itself.
    pub fn tenant(self, tenant: impl Into<String>) -> Self {
        self.claim("tenant", tenant.into())
    }

    /// OAuth scopes, as the space-separated `scope` claim `crucible_auth`
    /// reads into `Principal::scopes`.
    pub fn scopes<S: AsRef<str>>(self, scopes: impl IntoIterator<Item = S>) -> Self {
        let scopes: Vec<String> = scopes.into_iter().map(|s| s.as_ref().to_owned()).collect();
        self.claim("scope", scopes.join(" "))
    }

    /// `iat`, in seconds since the epoch.
    pub fn issued_at(self, seconds: u64) -> Self {
        self.claim("iat", seconds)
    }

    /// `exp`, in seconds since the epoch.
    pub fn expires_at(self, seconds: u64) -> Self {
        self.claim("exp", seconds)
    }

    /// `exp`, `lifetime` after `iat` (or after now, without one).
    pub fn expires_in(self, lifetime: Duration) -> Self {
        let start = self
            .0
            .get("iat")
            .and_then(Value::as_u64)
            .unwrap_or_else(now);
        self.expires_at(start.saturating_add(lifetime.as_secs()))
    }

    /// `nbf`, in seconds since the epoch.
    pub fn not_before(self, seconds: u64) -> Self {
        self.claim("nbf", seconds)
    }

    /// Any claim, replacing one of the same name.
    pub fn claim(mut self, name: impl Into<String>, value: impl Into<Value>) -> Self {
        self.0.insert(name.into(), value.into());
        self
    }

    /// Removes a claim, for a token missing one it needs.
    pub fn without(mut self, name: &str) -> Self {
        self.0.remove(name);
        self
    }

    pub fn get(&self, name: &str) -> Option<&Value> {
        self.0.get(name)
    }

    pub fn to_value(&self) -> Value {
        Value::Object(self.0.clone())
    }
}

impl From<Claims> for Value {
    fn from(claims: Claims) -> Self {
        Value::Object(claims.0)
    }
}

/// Seconds since the epoch.
pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}
