use crate::OAuthError;
use std::collections::BTreeSet;
use url::{Host, Url};

/// Schemes that a browser or operating system interprets itself. They can run
/// script, read local data or load a page, and none can name an installed app.
const RESERVED_SCHEMES: &[&str] = &[
    "about",
    "blob",
    "brave",
    "cid",
    "data",
    "devtools",
    "edge",
    "extension",
    "feed",
    "file",
    "filesystem",
    "ftp",
    "http",
    "https",
    "intent",
    "isolated-app",
    "jar",
    "javascript",
    "livescript",
    "mailto",
    "mhtml",
    "microsoft-edge",
    "mid",
    "mocha",
    "opera",
    "res",
    "resource",
    "sms",
    "tel",
    "urn",
    "vbscript",
    "view-source",
    "vivaldi",
    "ws",
    "wss",
    "wyciwyg",
];

/// Browser-internal families, and the prefixes any website or extension can
/// claim with `registerProtocolHandler`.
const RESERVED_PREFIXES: &[&str] = &[
    "chrome",
    "moz-",
    "ms-browser-",
    "safari-",
    "x-safari-",
    "web+",
    "ext+",
];

/// Complete callback addresses of native apps that use a private-use URI
/// scheme ([RFC 8252 section 7.1](https://www.rfc-editor.org/rfc/rfc8252#section-7.1)),
/// such as `cursor://anysphere.cursor-mcp/oauth/callback`. Empty by default.
///
/// Every comparison is on the exact string. No rule derives an entry from its
/// scheme, because an operating system lets any installed app claim one.
#[derive(Clone, Debug, Default)]
pub struct NativeCallbacks(BTreeSet<String>);

impl NativeCallbacks {
    /// Name each callback in full. Fails on `http`, `https` and every scheme
    /// a browser handles itself, on a bare scheme, and on an address that is
    /// not in canonical form.
    pub fn allowlist(
        callbacks: impl IntoIterator<Item = impl AsRef<str>>,
    ) -> Result<Self, OAuthError> {
        callbacks
            .into_iter()
            .map(|callback| {
                let raw = callback.as_ref();
                private_use(raw)
                    .then(|| raw.to_owned())
                    .ok_or(OAuthError::InvalidRedirectUri)
            })
            .collect::<Result<_, _>>()
            .map(Self)
    }

    /// A callback this server accepts: an HTTPS or loopback address, or a
    /// listed native one.
    pub fn permits(&self, callback: &str) -> bool {
        self.0.contains(callback) || validate_redirect_uri(callback).is_some()
    }

    /// Like [`matches_redirect_uri`], and a listed native callback matches
    /// only itself. Checking the list here too means that removing an entry
    /// also stops clients that registered it earlier.
    pub fn matches(&self, registered: &str, requested: &str) -> bool {
        (registered == requested && self.0.contains(requested))
            || matches_redirect_uri(registered, requested)
    }
}

fn private_use(raw: &str) -> bool {
    canonical(raw).is_some_and(|url| {
        let scheme = url.scheme();
        // An opaque path (`app:callback`) names no address to compare.
        !url.cannot_be_a_base()
            && (url.host_str().is_some_and(|host| !host.is_empty())
                || !url.path().trim_matches('/').is_empty())
            && !RESERVED_SCHEMES.contains(&scheme)
            && !RESERVED_PREFIXES.iter().any(|p| scheme.starts_with(p))
            // The URL parser keeps characters RFC 3986 excludes, such as
            // quotes, that could end an attribute or header on a consent page.
            && raw
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._~:/?[]!$&()*+,;=%".contains(&b))
    })
}

fn canonical(raw: &str) -> Option<Url> {
    if raw.is_empty()
        || raw.len() > 512
        || raw.contains(['#', '@', '\\'])
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
        || raw.match_indices('%').any(|(i, _)| {
            raw.as_bytes()
                .get(i + 1..i + 3)
                .is_none_or(|pair| !pair.iter().all(u8::is_ascii_hexdigit))
        })
    {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    (url.as_str() == raw
        && !url.query_pairs().any(|(key, _)| {
            matches!(
                key.as_ref(),
                "code" | "state" | "iss" | "error" | "error_description" | "error_uri"
            )
        }))
    .then_some(url)
}

/// Parse only canonical HTTPS and loopback callback URLs. Never normalize a
/// supplied URI into a match for a different registered spelling.
pub fn validate_redirect_uri(raw: &str) -> Option<Url> {
    let url = canonical(raw)?;
    let host = url.host()?;
    let allowed = match url.scheme() {
        "http" => matches!(url.host_str()?, "localhost" | "127.0.0.1" | "[::1]"),
        "https" => match host {
            Host::Domain(domain) => {
                let name = domain.strip_suffix('.').unwrap_or(domain);
                name != "localhost"
                    && !name.ends_with(".localhost")
                    && name.len() <= 253
                    && name.split('.').all(|label| {
                        (1..=63).contains(&label.len())
                            && !label.starts_with('-')
                            && !label.ends_with('-')
                            && label
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    })
            }
            Host::Ipv4(ip) => !ip.is_loopback() && !ip.is_unspecified(),
            Host::Ipv6(ip) => {
                !ip.is_loopback()
                    && !ip.is_unspecified()
                    && ip
                        .to_ipv4_mapped()
                        .is_none_or(|ip| !ip.is_loopback() && !ip.is_unspecified())
            }
        },
        _ => false,
    };
    allowed.then_some(url)
}

/// Only the authorization step permits an ephemeral loopback listener port.
pub fn matches_redirect_uri(registered: &str, requested: &str) -> bool {
    let Some(request) = validate_redirect_uri(requested) else {
        return false;
    };
    if registered == requested {
        return true;
    }
    if request.scheme() != "http" {
        return false;
    }
    let Some(mut callback) = validate_redirect_uri(registered) else {
        return false;
    };
    callback.set_port(request.port()).is_ok() && callback == request
}
