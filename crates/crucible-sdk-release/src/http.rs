//! Downloads from a channel: HTTPS only, and a credential goes only where
//! it was issued (docs/sdk-packaging.md, "Credentials stay in the
//! environment").
//!
//! [`get`] follows redirects itself, so the rule is one function, tested
//! against a fake [`HttpTransport`]: every hop must be `https`, and the
//! `Authorization` header is sent only to the credential's own scheme, host
//! and port. A registry that hands its tarballs to a CDN (GitHub Packages
//! does) gets a signed URL there, and the token stays home.

use std::fmt;
use std::time::Duration;

use url::Url;

/// More redirects than this is an error.
pub const MAX_REDIRECTS: usize = 10;

/// An HTTP authorization for one origin. Its `Debug` never shows the
/// secret, and nothing in this crate prints or records it.
#[derive(Clone, PartialEq, Eq)]
pub struct Credential {
    origin: Origin,
    /// The path the credential was issued for (`/` for the whole host),
    /// always ending in `/`.
    path: String,
    authorization: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Origin {
    scheme: String,
    host: String,
    port: Option<u16>,
}

impl Origin {
    fn of(url: &Url) -> Option<Self> {
        Some(Self {
            scheme: url.scheme().to_owned(),
            host: url.host_str()?.to_ascii_lowercase(),
            port: url.port_or_known_default(),
        })
    }
}

impl Credential {
    /// `Authorization: Bearer <token>` for `registry`'s origin.
    pub fn bearer(registry: &Url, token: &str) -> Option<Self> {
        Self::new(registry, format!("Bearer {token}"))
    }

    /// `Authorization: Basic <encoded>` for `registry`'s origin, where
    /// `encoded` is already base64 (`user:password`), as npm's `_auth` is.
    pub fn basic(registry: &Url, encoded: &str) -> Option<Self> {
        Self::new(registry, format!("Basic {encoded}"))
    }

    pub(crate) fn raw(registry: &Url, token: &str) -> Option<Self> {
        Self::new(registry, token.to_owned())
    }

    fn new(registry: &Url, authorization: String) -> Option<Self> {
        // Never a credential for plain HTTP, even to build one.
        (registry.scheme() == "https").then_some(())?;
        Some(Self {
            origin: Origin::of(registry)?,
            path: "/".into(),
            authorization,
        })
    }

    /// The credential, limited to requests under `path` on its origin, as
    /// npm limits a key such as `//r.example/team/:_authToken`.
    pub fn under(mut self, path: &str) -> Self {
        let mut path = format!("/{}", path.trim_start_matches('/'));
        if !path.ends_with('/') {
            path.push('/');
        }
        self.path = path;
        self
    }

    /// Whether this credential may be sent to `url`: the same scheme, host
    /// and port it was issued for, and HTTPS.
    pub fn applies_to(&self, url: &Url) -> bool {
        url.scheme() == "https"
            && Origin::of(url).as_ref() == Some(&self.origin)
            && url.path().starts_with(&self.path)
    }

    /// `text` with this credential's secret replaced, for a tool's output
    /// that might echo it.
    pub fn redact(&self, text: &str) -> String {
        let secret = self
            .authorization
            .split_once(' ')
            .map_or(self.authorization.as_str(), |(_, secret)| secret);
        if secret.is_empty() {
            text.to_owned()
        } else {
            text.replace(secret, "<redacted>")
        }
    }
}

impl fmt::Debug for Credential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credential")
            .field("origin", &self.origin)
            .field("path", &self.path)
            .field("authorization", &"<redacted>")
            .finish()
    }
}

/// One request, without following redirects.
#[derive(Debug, Clone, Copy)]
pub struct HttpRequest<'a> {
    pub url: &'a Url,
    pub accept: &'a str,
    /// The `Authorization` header, when [`get`] decided it may go here.
    pub authorization: Option<&'a str>,
    /// The most body bytes to read; more is an error.
    pub limit: u64,
}

/// One response. A redirect's body is not read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub location: Option<String>,
    pub body: Vec<u8>,
}

/// Sends one request and returns its response, never following a
/// redirect. [`UreqTransport`] is the real one.
pub trait HttpTransport {
    fn get(&self, request: &HttpRequest<'_>) -> Result<HttpResponse, String>;

    /// Revoke an ephemeral publishing token without following redirects.
    fn revoke(&self, _url: &Url, _token: &str) -> Result<(), String> {
        Err("token revocation is unavailable".into())
    }

    /// A single OIDC request. Never follows a redirect or exposes the body.
    fn exchange(
        &self,
        _url: &Url,
        _bearer: Option<&str>,
        _json: Option<&str>,
    ) -> Result<Vec<u8>, String> {
        Err("OIDC exchange is unavailable".into())
    }
}

impl<T: HttpTransport + ?Sized> HttpTransport for &T {
    fn get(&self, request: &HttpRequest<'_>) -> Result<HttpResponse, String> {
        (**self).get(request)
    }

    fn revoke(&self, url: &Url, token: &str) -> Result<(), String> {
        (**self).revoke(url, token)
    }

    fn exchange(
        &self,
        url: &Url,
        bearer: Option<&str>,
        json: Option<&str>,
    ) -> Result<Vec<u8>, String> {
        (**self).exchange(url, bearer, json)
    }
}

impl<T: HttpTransport + ?Sized> HttpTransport for std::rc::Rc<T> {
    fn get(&self, request: &HttpRequest<'_>) -> Result<HttpResponse, String> {
        (**self).get(request)
    }

    fn revoke(&self, url: &Url, token: &str) -> Result<(), String> {
        (**self).revoke(url, token)
    }

    fn exchange(
        &self,
        url: &Url,
        bearer: Option<&str>,
        json: Option<&str>,
    ) -> Result<Vec<u8>, String> {
        (**self).exchange(url, bearer, json)
    }
}

/// HTTPS with rustls and the webpki roots.
pub struct UreqTransport {
    agent: ureq::Agent,
}

impl UreqTransport {
    pub fn new() -> Self {
        Self::with_tls(ureq::tls::TlsConfig::default())
    }

    pub(crate) fn with_tls(tls: ureq::tls::TlsConfig) -> Self {
        let agent = ureq::Agent::config_builder()
            .tls_config(tls)
            // Redirects are `get`'s, so it decides where a credential goes.
            .max_redirects(0)
            .https_only(true)
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(300)))
            .user_agent(format!("crucible/{}", env!("CARGO_PKG_VERSION")))
            .build()
            .new_agent();
        Self { agent }
    }
}

impl Default for UreqTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl HttpTransport for UreqTransport {
    fn revoke(&self, url: &Url, token: &str) -> Result<(), String> {
        let response = self
            .agent
            .delete(url.as_str())
            .header("Authorization", format!("Bearer {token}"))
            .call()
            .map_err(|_| "token revocation request failed".to_owned())?;
        if response.status().is_success() {
            Ok(())
        } else {
            Err(format!(
                "token revocation returned HTTP {}",
                response.status().as_u16()
            ))
        }
    }

    fn exchange(
        &self,
        url: &Url,
        bearer: Option<&str>,
        json: Option<&str>,
    ) -> Result<Vec<u8>, String> {
        if json.is_some() && bearer.is_some() {
            return Err("OIDC JSON exchanges cannot carry bearer authorization".into());
        }
        let response = if let Some(json) = json {
            self.agent
                .post(url.as_str())
                .header("Content-Type", "application/json")
                .send(json)
        } else {
            let mut request = self
                .agent
                .get(url.as_str())
                .header("Accept", "application/json");
            if let Some(bearer) = bearer {
                request = request.header("Authorization", format!("Bearer {bearer}"));
            }
            request.call()
        };
        let mut response = response.map_err(|_| "OIDC request failed".to_owned())?;
        if !response.status().is_success() {
            return Err(format!("OIDC returned HTTP {}", response.status().as_u16()));
        }
        response
            .body_mut()
            .with_config()
            .limit(1024 * 1024)
            .read_to_vec()
            .map_err(|_| "could not read the OIDC response".into())
    }

    fn get(&self, request: &HttpRequest<'_>) -> Result<HttpResponse, String> {
        if request.url.scheme() != "https" {
            return Err(format!("refusing {}: HTTPS only", display(request.url)));
        }
        let mut builder = self
            .agent
            .get(request.url.as_str())
            .header("Accept", request.accept);
        if let Some(authorization) = request.authorization {
            builder = builder.header("Authorization", authorization);
        }
        // ureq's errors name the host at most, never a header.
        let mut response = builder
            .call()
            .map_err(|error| format!("{}: {error}", display(request.url)))?;
        let status = response.status().as_u16();
        let location = response
            .headers()
            .get("location")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let body = if (300..400).contains(&status) {
            Vec::new()
        } else {
            response
                .body_mut()
                .with_config()
                .limit(request.limit)
                .read_to_vec()
                .map_err(|error| format!("{}: {error}", display(request.url)))?
        };
        Ok(HttpResponse {
            status,
            location,
            body,
        })
    }
}

pub(crate) fn tls_config(
    path: &std::path::Path,
    variable: &str,
) -> Result<ureq::tls::TlsConfig, String> {
    use ureq::tls::{PemItem, RootCerts, TlsConfig, parse_pem};
    let pem = std::fs::read(path).map_err(|error| format!("cannot read {variable}: {error}"))?;
    let mut certs = Vec::new();
    for item in parse_pem(&pem) {
        match item.map_err(|error| format!("cannot parse {variable}: {error}"))? {
            PemItem::Certificate(cert) => certs.push(cert),
            _ => continue,
        }
    }
    if certs.is_empty() {
        return Err(format!("{variable} contains no certificates"));
    }
    Ok(TlsConfig::builder()
        .root_certs(RootCerts::new_with_certs(&certs))
        .build())
}

/// GETs `url`, following up to [`MAX_REDIRECTS`] redirects. Every hop must
/// be HTTPS; `credential` is attached only to hops it
/// [applies to](Credential::applies_to).
pub fn get(
    transport: &dyn HttpTransport,
    url: &Url,
    accept: &str,
    credential: Option<&Credential>,
    limit: u64,
) -> Result<HttpResponse, String> {
    get_with_url(transport, url, accept, credential, limit).map(|(response, _)| response)
}

/// Like [`get`], also returns the final URL for resolving relative links.
pub(crate) fn get_with_url(
    transport: &dyn HttpTransport,
    url: &Url,
    accept: &str,
    credential: Option<&Credential>,
    limit: u64,
) -> Result<(HttpResponse, Url), String> {
    let mut url = url.clone();
    for _ in 0..=MAX_REDIRECTS {
        if url.scheme() != "https" {
            return Err(format!(
                "refusing {}: Crucible downloads over HTTPS only",
                display(&url)
            ));
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(format!(
                "refusing {}: URL contains credentials",
                display(&url)
            ));
        }
        let authorization = credential
            .filter(|credential| credential.applies_to(&url))
            .map(|credential| credential.authorization.as_str());
        let response = transport.get(&HttpRequest {
            url: &url,
            accept,
            authorization,
            limit,
        })?;
        if !matches!(response.status, 301 | 302 | 303 | 307 | 308) {
            return Ok((response, url));
        }
        let location = response.location.as_deref().ok_or_else(|| {
            format!(
                "{} redirected ({}) without a Location",
                display(&url),
                response.status
            )
        })?;
        url = url
            .join(location)
            .map_err(|error| format!("{} redirected to an invalid URL: {error}", display(&url)))?;
    }
    Err(format!(
        "more than {MAX_REDIRECTS} redirects, the last to {}",
        display(&url)
    ))
}

/// `url` for a message: scheme, host, port and path. User info, query and
/// fragment can hold a signature or token, so they never appear.
pub fn display(url: &Url) -> String {
    let mut shown = format!("{}://{}", url.scheme(), url.host_str().unwrap_or(""));
    if let Some(port) = url.port() {
        shown.push_str(&format!(":{port}"));
    }
    shown.push_str(url.path());
    shown
}

#[cfg(test)]
mod tests {
    use super::{
        Credential, HttpRequest, HttpResponse, HttpTransport, UreqTransport, display, get,
    };
    use std::cell::RefCell;
    use url::Url;

    /// Answers from a script and records whether each request carried the
    /// credential.
    struct Script {
        responses: RefCell<Vec<(String, HttpResponse)>>,
        seen: RefCell<Vec<(String, Option<String>)>>,
    }

    impl Script {
        fn new(responses: &[(&str, u16, Option<&str>)]) -> Self {
            Self {
                responses: RefCell::new(
                    responses
                        .iter()
                        .map(|(url, status, location)| {
                            (
                                (*url).to_owned(),
                                HttpResponse {
                                    status: *status,
                                    location: location.map(str::to_owned),
                                    body: b"ok".to_vec(),
                                },
                            )
                        })
                        .collect(),
                ),
                seen: RefCell::default(),
            }
        }
    }

    impl HttpTransport for Script {
        fn get(&self, request: &HttpRequest<'_>) -> Result<HttpResponse, String> {
            self.seen.borrow_mut().push((
                request.url.to_string(),
                request.authorization.map(str::to_owned),
            ));
            let mut responses = self.responses.borrow_mut();
            let index = responses
                .iter()
                .position(|(url, _)| url == request.url.as_str())
                .ok_or_else(|| format!("unexpected {}", request.url))?;
            Ok(responses.remove(index).1)
        }
    }

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    fn token() -> Credential {
        Credential::bearer(&url("https://npm.pkg.github.com/"), "s3cret").unwrap()
    }

    #[test]
    fn the_credential_stays_on_its_origin_across_redirects() {
        let script = Script::new(&[
            (
                "https://npm.pkg.github.com/download/a.tgz",
                302,
                Some("/download/b.tgz"),
            ),
            (
                "https://npm.pkg.github.com/download/b.tgz",
                307,
                Some("https://pkg-npm.githubusercontent.com/b.tgz?sig=1"),
            ),
            (
                "https://pkg-npm.githubusercontent.com/b.tgz?sig=1",
                302,
                Some("https://npm.pkg.github.com:443/final.tgz"),
            ),
            ("https://npm.pkg.github.com/final.tgz", 200, None),
        ]);
        let response = get(
            &script,
            &url("https://npm.pkg.github.com/download/a.tgz"),
            "*/*",
            Some(&token()),
            100,
        )
        .unwrap();
        assert_eq!(response.body, b"ok");
        let seen = script.seen.borrow();
        let sent: Vec<bool> = seen.iter().map(|(_, auth)| auth.is_some()).collect();
        // Same origin (the explicit :443 is the default port), other host,
        // back home.
        assert_eq!(sent, [true, true, false, true]);
        assert_eq!(seen[0].1.as_deref(), Some("Bearer s3cret"));
    }

    #[test]
    fn a_different_port_or_scheme_is_another_origin() {
        let credential = token();
        assert!(credential.applies_to(&url("https://npm.pkg.github.com/x")));
        assert!(credential.applies_to(&url("https://NPM.pkg.github.com:443/x")));
        assert!(!credential.applies_to(&url("https://npm.pkg.github.com:8443/x")));
        assert!(!credential.applies_to(&url("http://npm.pkg.github.com/x")));
        assert!(!credential.applies_to(&url("https://evil.example/x")));
        assert!(Credential::bearer(&url("http://registry.example/"), "t").is_none());
    }

    /// A credential for one path on a host goes only to requests under it:
    /// a tarball or redirect elsewhere on the host gets none.
    #[test]
    fn a_path_scoped_credential_stays_under_its_path() {
        let credential = Credential::bearer(&url("https://r.example/Internal/"), "t")
            .unwrap()
            .under("/Internal/");
        assert!(credential.applies_to(&url("https://r.example/Internal/pkg")));
        assert!(credential.applies_to(&url("https://r.example/Internal/-/pkg-1.0.0.tgz")));
        assert!(!credential.applies_to(&url("https://r.example/internal/pkg")));
        assert!(!credential.applies_to(&url("https://r.example/other/pkg.tgz")));
        assert!(!credential.applies_to(&url("https://r.example/InternalX/pkg")));
        let script = Script::new(&[
            (
                "https://r.example/Internal/pkg",
                302,
                Some("/other/pkg.tgz"),
            ),
            ("https://r.example/other/pkg.tgz", 200, None),
        ]);
        get(
            &script,
            &url("https://r.example/Internal/pkg"),
            "*/*",
            Some(&credential),
            10,
        )
        .unwrap();
        let sent: Vec<bool> = script
            .seen
            .borrow()
            .iter()
            .map(|(_, auth)| auth.is_some())
            .collect();
        assert_eq!(sent, [true, false]);
    }

    #[test]
    fn plain_http_is_refused_even_after_a_redirect() {
        let script = Script::new(&[(
            "https://registry.example/a.tgz",
            301,
            Some("http://registry.example/a.tgz"),
        )]);
        let error = get(
            &script,
            &url("https://registry.example/a.tgz"),
            "*/*",
            None,
            100,
        )
        .unwrap_err();
        assert!(error.contains("HTTPS only"), "{error}");
        assert_eq!(script.seen.borrow().len(), 1);
        let error = get(
            &script,
            &url("http://registry.example/a.tgz"),
            "*/*",
            None,
            100,
        )
        .unwrap_err();
        assert!(error.contains("HTTPS only"), "{error}");
    }

    #[test]
    fn redirect_loops_and_missing_locations_fail() {
        let looping: Vec<(&str, u16, Option<&str>)> = (0..=super::MAX_REDIRECTS)
            .map(|_| ("https://r.example/a", 302, Some("https://r.example/a")))
            .collect();
        let error = get(
            &Script::new(&looping),
            &url("https://r.example/a"),
            "*/*",
            None,
            1,
        )
        .unwrap_err();
        assert!(error.contains("redirects"), "{error}");
        let error = get(
            &Script::new(&[("https://r.example/a", 302, None)]),
            &url("https://r.example/a"),
            "*/*",
            None,
            1,
        )
        .unwrap_err();
        assert!(error.contains("without a Location"), "{error}");
    }

    #[test]
    fn urls_are_shown_without_secrets() {
        assert_eq!(
            display(&url(
                "https://user:pw@cdn.example:8443/a.tgz?X-Amz-Signature=abc#f"
            )),
            "https://cdn.example:8443/a.tgz"
        );
        let shown = format!("{:?}", token());
        assert!(!shown.contains("s3cret"), "{shown}");
    }

    #[test]
    fn the_real_transport_refuses_plain_http_without_connecting() {
        let error = UreqTransport::new()
            .get(&HttpRequest {
                url: &url("http://127.0.0.1:9/x"),
                accept: "*/*",
                authorization: Some("Bearer t"),
                limit: 1,
            })
            .unwrap_err();
        assert!(error.contains("HTTPS only"), "{error}");
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn revocation_uses_authenticated_https_delete_and_refuses_redirects() {
        use std::io::{BufRead, BufReader};
        use std::path::Path;
        use std::process::{Command, Stdio};

        let staging = tempfile::tempdir().unwrap();
        let script =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/test_cargo_sdk_release.py");
        let mut child = Command::new("python3")
            .arg(script)
            .arg("--revocation-server")
            .arg(staging.path())
            .stdout(Stdio::piped())
            .spawn()
            .expect("start local HTTPS revocation server");
        let mut ready = String::new();
        let result = (|| {
            BufReader::new(child.stdout.take().expect("server stdout"))
                .read_line(&mut ready)
                .map_err(|error| error.to_string())?;
            let server: serde_json::Value =
                serde_json::from_str(&ready).map_err(|error| error.to_string())?;
            let port = server["port"].as_u64().ok_or("server omitted its port")?;
            let cert = Path::new(server["cert"].as_str().ok_or("server omitted its cert")?);
            let transport = UreqTransport::with_tls(super::tls_config(cert, "test certificate")?);
            let origin = format!("https://127.0.0.1:{port}");
            let revoked = transport.revoke(&url(&format!("{origin}/tokens")), "local-minted-token");
            let redirect =
                transport.revoke(&url(&format!("{origin}/redirect")), "local-minted-token");
            Ok::<_, String>((revoked, redirect))
        })();
        let _ = child.kill();
        child.wait().expect("reap local HTTPS server");
        let (revoked, redirect) = result.unwrap();
        assert_eq!(revoked, Ok(()));
        assert_eq!(redirect, Err("token revocation returned HTTP 307".into()));
    }
}
