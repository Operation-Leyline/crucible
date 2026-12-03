//! The browser WebSocket API can offer subprotocols but cannot set an
//! Authorization header. Negotiate a fixed protocol and turn its companion
//! credential offer into the same header a native client would send.

use axum::http::header::{AUTHORIZATION, SEC_WEBSOCKET_PROTOCOL};
use axum::http::{HeaderMap, HeaderValue};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

pub(super) const PROTOCOL: &str = "crucible.json.v1";
const BEARER: &str = "crucible.bearer.";

/// Remove the credential offer before handing the handshake to middleware.
/// The caller may select only the public protocol, after the pipeline accepts.
pub(super) fn negotiate(headers: &mut HeaderMap) -> Result<bool, ()> {
    let mut protocol = false;
    let mut credential = None;
    for value in headers.get_all(SEC_WEBSOCKET_PROTOCOL) {
        for offer in value.to_str().map_err(|_| ())?.split(',').map(str::trim) {
            if offer == PROTOCOL {
                protocol = true;
            } else if let Some(encoded) = offer.strip_prefix(BEARER)
                && credential.replace(encoded).is_some()
            {
                return Err(());
            }
        }
    }
    if let Some(encoded) = credential {
        if !protocol || headers.contains_key(AUTHORIZATION) {
            return Err(());
        }
        let token = URL_SAFE_NO_PAD.decode(encoded).map_err(|_| ())?;
        // RFC 6750 b64token, including base64url and JWT bearer tokens.
        let (data, padding) = token.split_at(
            token
                .iter()
                .position(|byte| *byte == b'=')
                .unwrap_or(token.len()),
        );
        if data.is_empty()
            || !data
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || b"-._~+/".contains(b))
            || !padding.iter().all(|byte| *byte == b'=')
        {
            return Err(());
        }
        let mut bearer = b"Bearer ".to_vec();
        bearer.extend(token);
        let mut bearer = HeaderValue::from_bytes(&bearer).map_err(|_| ())?;
        bearer.set_sensitive(true);
        headers.remove(SEC_WEBSOCKET_PROTOCOL);
        headers.insert(SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_static(PROTOCOL));
        headers.insert(AUTHORIZATION, bearer);
    }
    Ok(protocol)
}

#[cfg(test)]
mod tests {
    use super::{
        AUTHORIZATION, HeaderMap, HeaderValue, PROTOCOL, SEC_WEBSOCKET_PROTOCOL, negotiate,
    };

    #[test]
    fn refuses_malformed_and_ambiguous_bearer_offers() {
        for value in [
            "crucible.bearer.dG9rZW4tMQ",
            "crucible.json.v1, crucible.bearer.!!!",
            "crucible.json.v1, crucible.bearer.dG9rZW4tMQ==",
            "crucible.json.v1, crucible.bearer.YSBi", // a b
            "crucible.json.v1, crucible.bearer.YT1i", // a=b
            "crucible.json.v1, crucible.bearer.dG9rZW4tMQ, crucible.bearer.dG9rZW4tMg",
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_static(value));
            assert_eq!(negotiate(&mut headers), Err(()), "{value}");
            assert!(!headers.contains_key(AUTHORIZATION));
        }
    }

    #[test]
    fn replaces_the_offer_with_sensitive_bearer_auth_and_a_public_protocol() {
        let mut headers = HeaderMap::new();
        headers.append(SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_static(PROTOCOL));
        // "a+/=" contains RFC 6750 token characters that need transport encoding.
        headers.append(
            SEC_WEBSOCKET_PROTOCOL,
            HeaderValue::from_static("crucible.bearer.YSsvPQ"),
        );
        assert_eq!(negotiate(&mut headers), Ok(true));
        assert_eq!(headers[AUTHORIZATION], "Bearer a+/=");
        assert!(headers[AUTHORIZATION].is_sensitive());
        assert_eq!(headers[SEC_WEBSOCKET_PROTOCOL], PROTOCOL);
        assert_eq!(headers.get_all(SEC_WEBSOCKET_PROTOCOL).iter().count(), 1);
    }
}
