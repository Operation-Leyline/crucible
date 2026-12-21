use url::{Host, Url};

/// Parse only canonical callback URLs. Never normalize a supplied URI into
/// a match for a different registered spelling.
pub fn validate_redirect_uri(raw: &str) -> Option<Url> {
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
    if url.as_str() != raw
        || url.query_pairs().any(|(key, _)| {
            matches!(
                key.as_ref(),
                "code" | "state" | "iss" | "error" | "error_description" | "error_uri"
            )
        })
    {
        return None;
    }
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
