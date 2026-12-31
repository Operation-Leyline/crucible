use super::claims::now;
use super::key_material::{KeyMaterial, key, seed};
use super::{Claims, NegativeCase, malformed_bearers};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use crucible_auth::{Algorithm, AuthError, IssuerConfig, JwtAuthenticator};
use jsonwebtoken::{EncodingKey, Header, encode};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::SystemTime;

/// The issuer URL test tokens carry unless a test names its own.
pub const TEST_ISSUER: &str = "https://issuer.test";
/// The audience (client) [`TestIssuer::claims`] addresses.
pub const TEST_AUDIENCE: &str = "test-client";

/// An identity provider for tests: one signing key, its public JWKS, and
/// tokens with any claims, signed or deliberately broken. Nothing is
/// fetched: [`authenticator`](Self::authenticator) pins the key set.
///
/// Keys are generated from a seed of the issuer, the algorithm and the
/// generation ([`rotated`](Self::rotated)), so a test's keys are the same on
/// every run. They are test keys: anyone can grow them again, so they must
/// never verify anything outside a test.
#[derive(Clone)]
pub struct TestIssuer {
    issuer: String,
    kid: String,
    algorithm: Algorithm,
    generation: u64,
    key: Arc<KeyMaterial>,
}

impl std::fmt::Debug for TestIssuer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TestIssuer")
            .field("issuer", &self.issuer)
            .field("kid", &self.kid)
            .field("algorithm", &self.algorithm)
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

impl TestIssuer {
    /// An issuer signing with `algorithm`: RS256, ES256 or EdDSA.
    /// `crucible_auth::JwtAuthenticator` verifies RS256 and ES256 only; an
    /// EdDSA issuer is for a service's own verifier, or for testing that an
    /// unsupported algorithm is refused.
    pub fn new(issuer: impl Into<String>, algorithm: Algorithm) -> Result<Self, AuthError> {
        Self::generation(issuer.into(), algorithm, 0)
    }

    /// An RS256 issuer. Panics only if key generation fails, which it does not.
    pub fn rs256(issuer: impl Into<String>) -> Self {
        Self::new(issuer, Algorithm::RS256).expect("an RS256 test key")
    }

    pub fn es256(issuer: impl Into<String>) -> Self {
        Self::new(issuer, Algorithm::ES256).expect("an ES256 test key")
    }

    pub fn eddsa(issuer: impl Into<String>) -> Self {
        Self::new(issuer, Algorithm::EdDSA).expect("an EdDSA test key")
    }

    fn generation(
        issuer: String,
        algorithm: Algorithm,
        generation: u64,
    ) -> Result<Self, AuthError> {
        let name = format!("{algorithm:?}");
        let seed = seed(&[
            issuer.as_bytes(),
            name.as_bytes(),
            &generation.to_be_bytes(),
        ]);
        Ok(Self {
            key: key(algorithm, seed)?,
            kid: format!("test-{}-{generation}", name.to_lowercase()),
            issuer,
            algorithm,
            generation,
        })
    }

    /// The same issuer under key ID `kid`.
    pub fn with_kid(mut self, kid: impl Into<String>) -> Self {
        self.kid = kid.into();
        self
    }

    /// The issuer's next key, as a rotation publishes it: another key under
    /// another key ID, same issuer and algorithm.
    pub fn rotated(&self) -> Self {
        Self::generation(self.issuer.clone(), self.algorithm, self.generation + 1)
            .expect("the algorithm generated a key already")
    }

    pub fn issuer(&self) -> &str {
        &self.issuer
    }

    pub fn kid(&self) -> &str {
        &self.kid
    }

    pub fn algorithm(&self) -> Algorithm {
        self.algorithm
    }

    /// The public key as a JWK, with its `kid`.
    pub fn jwk(&self) -> Value {
        let mut jwk = self.key.public.clone();
        jwk["kid"] = Value::from(self.kid.clone());
        jwk
    }

    /// The public key set: `{"keys": [jwk]}`.
    pub fn jwks(&self) -> Value {
        json!({ "keys": [self.jwk()] })
    }

    /// Claims for `subject` from this issuer to [`TEST_AUDIENCE`], issued now
    /// and valid for an hour.
    pub fn claims(&self, subject: impl Into<String>) -> Claims {
        let now = now();
        Claims::new()
            .issuer(self.issuer.clone())
            .subject(subject)
            .audience(TEST_AUDIENCE)
            .issued_at(now)
            .expires_at(now + 3600)
    }

    /// A token with `claims`, signed by this issuer's key under its `kid`.
    pub fn mint(&self, claims: &Claims) -> String {
        self.mint_value(&claims.to_value())
    }

    /// [`mint`](Self::mint) with claims as any JSON (a mistyped claim, say).
    pub fn mint_value(&self, claims: &Value) -> String {
        let mut header = Header::new(self.algorithm);
        header.kid = Some(self.kid.clone());
        self.mint_with(header, claims)
    }

    /// A token with a header of the caller's own (`typ`, another `kid`),
    /// signed by this issuer's key. The header's `alg` must be this issuer's.
    pub fn mint_with(&self, header: Header, claims: &Value) -> String {
        encode(&header, claims, &self.key.encoding).expect("a test key signs any claims")
    }

    /// `Bearer <token>`: an `Authorization` header's value.
    pub fn bearer(&self, claims: &Claims) -> String {
        format!("Bearer {}", self.mint(claims))
    }

    /// A `crucible_auth` issuer policy trusting this issuer for tokens
    /// addressed (`aud`) to one of `audiences`, limited to its algorithm.
    pub fn issuer_config<S: Into<String>>(
        &self,
        audiences: impl IntoIterator<Item = S>,
    ) -> IssuerConfig {
        let audiences = audiences.into_iter().map(Into::into).collect();
        let mut config = IssuerConfig::new(
            self.issuer.clone(),
            format!("{}/jwks", self.issuer),
            audiences,
        );
        config.algorithms = vec![self.algorithm];
        config
    }

    /// A `JwtAuthenticator` with this issuer's key set pinned: nothing is
    /// fetched, and a token under any other key is refused.
    pub fn authenticator<S: Into<String>>(
        &self,
        audiences: impl IntoIterator<Item = S>,
    ) -> Result<JwtAuthenticator, AuthError> {
        JwtAuthenticator::with_jwks(self.issuer_config(audiences), self.jwks())
    }

    /// [`authenticator`](Self::authenticator) reading time from a fixed
    /// instant, for expiry tests that do not wait.
    pub fn authenticator_at<S: Into<String>>(
        &self,
        audiences: impl IntoIterator<Item = S>,
        now: SystemTime,
    ) -> Result<JwtAuthenticator, AuthError> {
        Ok(self.authenticator(audiences)?.clock(move || now))
    }

    /// The token, an hour past its expiry: beyond any verifier's leeway.
    pub fn expired(&self, claims: &Claims) -> String {
        let past = now().saturating_sub(7200);
        self.mint(&claims.clone().issued_at(past).expires_at(past + 3600))
    }

    /// The token, not valid for another hour (`nbf`).
    pub fn not_yet_valid(&self, claims: &Claims) -> String {
        self.mint(&claims.clone().not_before(now() + 3600))
    }

    /// The token addressed to an audience no verifier trusts.
    pub fn wrong_audience(&self, claims: &Claims) -> String {
        self.mint(&claims.clone().audience("unknown-audience.test"))
    }

    /// The token naming another issuer, signed by this issuer's key.
    pub fn wrong_issuer(&self, claims: &Claims) -> String {
        self.mint(&claims.clone().issuer("https://other-issuer.test"))
    }

    /// The token under a `kid` this issuer never published.
    pub fn forged_kid(&self, claims: &Claims) -> String {
        let mut header = Header::new(self.algorithm);
        header.kid = Some("forged-kid".into());
        self.mint_with(header, &claims.to_value())
    }

    /// The token under this issuer's `kid`, signed by another key.
    pub fn wrong_key(&self, claims: &Claims) -> String {
        self.rotated().with_kid(self.kid.clone()).mint(claims)
    }

    /// The token with `alg: none` and no signature.
    pub fn unsigned(&self, claims: &Claims) -> String {
        let header = json!({ "alg": "none", "typ": "JWT", "kid": self.kid });
        format!(
            "{}.{}.",
            URL_SAFE_NO_PAD.encode(header.to_string()),
            URL_SAFE_NO_PAD.encode(claims.to_value().to_string())
        )
    }

    /// The token signed with HS256 under the public key's text as the
    /// secret: the algorithm confusion a verifier must refuse.
    pub fn hmac_confusion(&self, claims: &Claims) -> String {
        let mut header = Header::new(Algorithm::HS256);
        header.kid = Some(self.kid.clone());
        let secret = self.jwk().to_string();
        encode(
            &header,
            &claims.to_value(),
            &EncodingKey::from_secret(secret.as_bytes()).expect("nonempty public JWK"),
        )
        .expect("HMAC signs any claims")
    }

    /// The token with its claims changed after signing: its subject gets a
    /// suffix, so the forged payload always differs from the signed one.
    pub fn tampered(&self, claims: &Claims) -> String {
        let token = self.mint(claims);
        let mut parts: Vec<&str> = token.split('.').collect();
        let subject = claims.get("sub").and_then(Value::as_str).unwrap_or("");
        let forged = claims
            .clone()
            .subject(format!("{subject}-forged"))
            .to_value()
            .to_string();
        let payload = URL_SAFE_NO_PAD.encode(forged);
        parts[1] = &payload;
        parts.join(".")
    }

    /// Every credential a verifier trusting this issuer for `claims`'
    /// audience must refuse: the malformed `Authorization` headers of
    /// [`malformed_bearers`], and tokens that are expired, not yet valid,
    /// for another audience or issuer, under a forged `kid`, signed by
    /// another key, unsigned, HMAC-confused, tampered with, or without a
    /// subject or an expiry.
    pub fn negative_cases(&self, claims: &Claims) -> Vec<NegativeCase> {
        let mut cases = malformed_bearers(&self.mint(claims));
        let tokens = [
            ("expired token", self.expired(claims)),
            ("token not yet valid", self.not_yet_valid(claims)),
            ("token for another audience", self.wrong_audience(claims)),
            ("token naming another issuer", self.wrong_issuer(claims)),
            ("token under a forged kid", self.forged_kid(claims)),
            ("token signed by another key", self.wrong_key(claims)),
            ("unsigned token (alg none)", self.unsigned(claims)),
            (
                "HS256 token keyed with the public key",
                self.hmac_confusion(claims),
            ),
            ("token tampered with after signing", self.tampered(claims)),
            (
                "token without a subject",
                self.mint(&claims.clone().without("sub")),
            ),
            (
                "token without an expiry",
                self.mint(&claims.clone().without("exp")),
            ),
        ];
        cases.extend(
            tokens
                .into_iter()
                .map(|(name, token)| NegativeCase::bearer(name, &token)),
        );
        cases
    }
}
