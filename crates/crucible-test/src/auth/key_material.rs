//! Signing keys generated from a seed, so a test's keys (and so its tokens'
//! signatures) are the same on every run, and generated once per process.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use crucible_auth::{Algorithm, AuthError};
use jsonwebtoken::EncodingKey;
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

/// A private key, and the public half as a JWK without its `kid`.
pub(crate) struct KeyMaterial {
    pub encoding: EncodingKey,
    pub public: Value,
}

type Keys = HashMap<(Algorithm, u64), Arc<KeyMaterial>>;

/// The key for `algorithm` grown from `seed`. RSA generation is slow in an
/// unoptimized test build, so each key is made once and shared.
pub(crate) fn key(algorithm: Algorithm, seed: u64) -> Result<Arc<KeyMaterial>, AuthError> {
    static KEYS: OnceLock<Mutex<Keys>> = OnceLock::new();
    let keys = KEYS.get_or_init(Default::default);
    // Held while generating, so two tests asking for one key make it once.
    let mut keys = keys
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(key) = keys.get(&(algorithm, seed)) {
        return Ok(Arc::clone(key));
    }
    let key = Arc::new(generate(algorithm, seed)?);
    keys.insert((algorithm, seed), Arc::clone(&key));
    Ok(key)
}

/// A stable 64-bit seed for `parts` (FNV-1a): the same issuer, algorithm and
/// generation always give the same key, and different ones different keys.
pub(crate) fn seed(parts: &[&[u8]]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for part in parts {
        for byte in part.iter().chain(&[0xff]) {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash
}

fn generate(algorithm: Algorithm, seed: u64) -> Result<KeyMaterial, AuthError> {
    let mut rng = StdRng::seed_from_u64(seed);
    let failed = |error: &dyn std::fmt::Display| AuthError::Configuration(error.to_string());
    match algorithm {
        Algorithm::RS256 => {
            use rsa::pkcs1::EncodeRsaPrivateKey;
            use rsa::traits::PublicKeyParts;
            let key = rsa::PrivateKey::new(&mut rng, 2048).map_err(|e| failed(&e))?;
            let der = key.to_pkcs1_der().map_err(|e| failed(&e))?;
            Ok(KeyMaterial {
                encoding: EncodingKey::from_rsa_der(der.as_bytes()),
                public: json!({
                    "kty": "RSA", "alg": "RS256", "use": "sig",
                    "n": URL_SAFE_NO_PAD.encode(key.n_bytes()),
                    "e": URL_SAFE_NO_PAD.encode(key.e_bytes()),
                }),
            })
        }
        Algorithm::ES256 => {
            use p256::{elliptic_curve::Generate, pkcs8::EncodePrivateKey};
            let key = p256::SecretKey::generate_from_rng(&mut rng);
            let der = key.to_pkcs8_der().map_err(|e| failed(&e))?;
            let point = key.public_key().to_sec1_bytes();
            Ok(KeyMaterial {
                encoding: EncodingKey::from_ec_der(der.as_bytes()),
                public: json!({
                    "kty": "EC", "crv": "P-256", "alg": "ES256", "use": "sig",
                    "x": URL_SAFE_NO_PAD.encode(&point[1..33]),
                    "y": URL_SAFE_NO_PAD.encode(&point[33..65]),
                }),
            })
        }
        Algorithm::EdDSA => {
            use ed25519_dalek::pkcs8::EncodePrivateKey;
            let mut secret = [0u8; 32];
            rng.fill_bytes(&mut secret);
            let key = ed25519_dalek::SigningKey::from_bytes(&secret);
            let der = key.to_pkcs8_der().map_err(|e| failed(&e))?;
            Ok(KeyMaterial {
                encoding: EncodingKey::from_ed_der(der.as_bytes()),
                public: json!({
                    "kty": "OKP", "crv": "Ed25519", "alg": "EdDSA", "use": "sig",
                    "x": URL_SAFE_NO_PAD.encode(key.verifying_key().as_bytes()),
                }),
            })
        }
        other => Err(AuthError::Configuration(format!(
            "test keys are RS256, ES256 or EdDSA, not {other:?}"
        ))),
    }
}
