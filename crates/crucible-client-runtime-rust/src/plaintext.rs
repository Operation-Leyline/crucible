//! Credentials stay off unencrypted connections, except to this machine.

/// Refuses an address that would carry credentials in the clear, naming it
/// without any credentials it holds.
pub(crate) fn refuse(scheme: &str, host: &str, port: Option<u16>) -> Result<(), String> {
    if matches!(scheme, "https" | "wss") || loopback(host) {
        return Ok(());
    }
    let port = port.map(|port| format!(":{port}")).unwrap_or_default();
    Err(format!(
        "refusing to send credentials over an unencrypted connection to {scheme}://{host}{port}: \
         use https, or set allow_plaintext_credentials"
    ))
}

/// Whether `host` is this machine: localhost, *.localhost, 127.0.0.0/8 or ::1.
fn loopback(host: &str) -> bool {
    // The URL parser canonicalizes case and the short and numeric IPv4 forms.
    let Ok(url) = reqwest::Url::parse(&format!("http://{host}")) else {
        return false;
    };
    let host = url.host_str().unwrap_or_default();
    host == "localhost"
        || host.ends_with(".localhost")
        || host == "[::1]"
        || host
            .parse::<std::net::Ipv4Addr>()
            .is_ok_and(|address| address.is_loopback())
}

#[cfg(test)]
mod tests {
    use super::refuse;

    #[test]
    fn only_this_machine_is_reached_unencrypted() {
        for host in [
            "localhost",
            "LOCALHOST",
            "api.localhost",
            "127.0.0.1",
            "127.10.20.30",
            "127.1",
            "[::1]",
        ] {
            assert_eq!(refuse("http", host, Some(8080)), Ok(()), "{host}");
            assert_eq!(refuse("ws", host, None), Ok(()), "{host}");
        }
        for host in [
            "api.example",
            "localhost.example.com",
            "notlocalhost",
            "127.0.0.1.example.com",
            "128.0.0.1",
            "0.0.0.0",
            "10.0.0.1",
            "[::2]",
            "[::ffff:127.0.0.1]",
            "",
        ] {
            assert!(refuse("http", host, None).is_err(), "{host}");
            assert!(refuse("ws", host, None).is_err(), "{host}");
            assert_eq!(refuse("https", host, None), Ok(()), "{host}");
            assert_eq!(refuse("wss", host, None), Ok(()), "{host}");
        }
    }

    #[test]
    fn a_refusal_names_the_address_and_both_ways_out() {
        assert_eq!(
            refuse("http", "api.example", Some(8080)).unwrap_err(),
            "refusing to send credentials over an unencrypted connection to http://api.example:8080: use https, or set allow_plaintext_credentials"
        );
    }
}
