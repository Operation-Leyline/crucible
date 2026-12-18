//! Credentials for tests, over `crucible_auth`, without a network.
//!
//! - [`TestIssuer`]: an identity provider with a deterministic RS256, ES256
//!   or EdDSA key. It mints tokens with any [`Claims`] (`sub`, `tenant`,
//!   `scope`, `exp`, `iss`, `aud`, any `kid`), publishes its JWKS, and
//!   builds a `JwtAuthenticator` with that key set pinned.
//! - [`NegativeCase`]s: the credentials a verifier must refuse, from
//!   [`TestIssuer::negative_cases`] (expired, wrong audience, forged `kid`,
//!   unsigned, tampered, ...) and [`malformed_bearers`] (missing, malformed or
//!   duplicated `Authorization` headers).
//! - [`principal`] and [`api_key_principal`]: `Principal`s to put in a
//!   request context directly.
//! - [`StaticTokens`]: an authenticator over fixed opaque tokens, for tests
//!   about authorization rather than verification.
//! - [`TestApiKeys`]: API keys in `crucible_auth`'s in-memory store, and an
//!   `ApiKeyAuthenticator` over them that sees a revocation at once.
//!
//! ```no_run
//! use crucible_test::auth::{TestIssuer, TEST_AUDIENCE};
//!
//! # async fn example() {
//! let issuer = TestIssuer::es256("https://issuer.test");
//! let verifier = issuer.authenticator([TEST_AUDIENCE]).unwrap();
//! let claims = issuer.claims("alice").tenant("t-1").scopes(["books:read"]);
//! let principal = verifier.verify(&issuer.mint(&claims)).await.unwrap();
//! assert_eq!(principal.subject, "alice");
//! for case in issuer.negative_cases(&claims) {
//!     // send a request with `case.apply(request.headers_mut())`: each is a 401
//! }
//! # }
//! ```

mod claims;
mod key_material;
mod negative_case;
mod static_tokens;
mod test_api_keys;
mod test_issuer;

pub use claims::Claims;
pub use crucible_auth::{Algorithm, Principal, TokenKind};
pub use negative_case::{NegativeCase, malformed_bearers};
pub use static_tokens::StaticTokens;
pub use test_api_keys::TestApiKeys;
pub use test_issuer::{TEST_AUDIENCE, TEST_ISSUER, TestIssuer};

/// A principal authenticated by an access token from [`TEST_ISSUER`]: no
/// client, scopes, groups or tenant until the `with_*` setters add them.
pub fn principal(subject: impl Into<String>) -> Principal {
    Principal::new(subject, TEST_ISSUER, TokenKind::Access)
}

/// A principal authenticated by an API key, as `ApiKeyAuthenticator` builds
/// one: the key's ID as the subject, issuer `api-key`, bound to `tenant`.
pub fn api_key_principal(key_id: impl Into<String>, tenant: impl Into<String>) -> Principal {
    Principal::new(key_id, "api-key", TokenKind::ApiKey).with_tenant(tenant)
}
