use crate::OAuthError;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

pub(crate) const CLIENT: &str = "dcr_";
pub(crate) const TRANSACTION: &str = "otx_";
pub(crate) const CODE: &str = "oac_";
pub(crate) const REFRESH: &str = "ort_";
pub(crate) const ACCESS: &str = "oat_";
pub(crate) const GRANT: &str = "ogr_";

pub(crate) fn generate(prefix: &str) -> Result<String, OAuthError> {
    let mut bytes = [0; 32];
    let len = if matches!(prefix, CLIENT | GRANT) {
        16
    } else {
        32
    };
    getrandom::fill(&mut bytes[..len]).map_err(|_| OAuthError::ServerError)?;
    Ok(format!("{prefix}{}", URL_SAFE_NO_PAD.encode(&bytes[..len])))
}

pub(crate) fn valid_token(token: &str, prefix: &str) -> bool {
    token.strip_prefix(prefix).is_some_and(valid_challenge)
}

pub fn sha256_hex(value: &str) -> String {
    format!("{:x}", Sha256::digest(value.as_bytes()))
}

pub(crate) fn equal(left: &str, right: &str) -> bool {
    left.as_bytes().ct_eq(right.as_bytes()).into()
}

pub(crate) fn valid_challenge(challenge: &str) -> bool {
    challenge.len() == 43
        && URL_SAFE_NO_PAD
            .decode_slice(challenge, &mut [0; 32])
            .is_ok()
}

pub(crate) fn verify_pkce(verifier: &str, challenge: &str) -> bool {
    (43..=128).contains(&verifier.len())
        && verifier
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
        && equal(&URL_SAFE_NO_PAD.encode(Sha256::digest(verifier)), challenge)
}

#[cfg(test)]
mod tests {
    use super::{sha256_hex, verify_pkce};
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use sha2::{Digest, Sha256};

    #[test]
    fn pkce_checks_syntax_even_when_hashes_match() {
        for (verifier, valid) in [
            ("a".repeat(42), false),
            ("a".repeat(43), true),
            ("-._~".repeat(32), true),
            ("a".repeat(129), false),
            ("+".repeat(43), false),
            ("é".repeat(24), false),
        ] {
            let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(&verifier));
            assert_eq!(verify_pkce(&verifier, &challenge), valid);
        }
        assert_eq!(
            sha256_hex("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
