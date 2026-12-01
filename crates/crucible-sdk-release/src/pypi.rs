//! Python index discovery and publishing of the tested wheel and sdist.

use std::collections::BTreeMap;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::process::Command;

use base64::Engine as _;
use crucible_codegen_common::metadata::canonical_host;
use scraper::{Html, Selector};
use semver::Version;
use serde::Deserialize;
use url::Url;

use crate::archive::{extract_tree_archive, read_tarball_matching, sha256_bytes, sha256_file};
use crate::channel::{Channel, ChannelError, PublishOutcome, PublishRequest, Published};
use crate::command::CommandLine;
use crate::http::{self, Credential, HttpTransport, UreqTransport};
use crate::provenance::{MODEL_FILE, PROVENANCE_FILE, Provenance};
use crate::release::{LastRelease, ReleaseRef};

const INDEX_LIMIT: u64 = 32 * 1024 * 1024;
const ARTIFACT_LIMIT: u64 = 128 * 1024 * 1024;
const RECORD_LIMIT: u64 = 16 * 1024 * 1024;

/// The upload repository and distribution name from the SDK declaration.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, Deserialize)]
pub struct PypiChannelConfig {
    pub repository: String,
    pub package: String,
}

impl PypiChannelConfig {
    /// Whether this repository accepts public PyPI releases.
    pub fn is_public(&self) -> bool {
        crucible_codegen_common::metadata::is_public_pypi_registry(&self.repository)
    }
}

/// Reads a Python package index and publishes tested distributions.
pub struct PypiChannel {
    upload: Url,
    index: Url,
    oidc: Url,
    package: String,
    warehouse: bool,
    read_auth: Option<Credential>,
    http: Box<dyn HttpTransport>,
}

#[derive(Clone)]
struct Distribution {
    version: Version,
    filename: String,
    url: Url,
    sha256: Option<String>,
    yanked: bool,
}

#[derive(Deserialize)]
struct WarehouseIndex {
    releases: BTreeMap<String, Vec<Entry>>,
}

#[derive(Deserialize)]
struct SimpleIndex {
    files: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    filename: String,
    url: String,
    #[serde(default, alias = "digests")]
    hashes: BTreeMap<String, String>,
    #[serde(default)]
    yanked: serde_json::Value,
}

impl Entry {
    fn yanked(&self) -> bool {
        self.yanked == true || self.yanked.as_str().is_some_and(|value| !value.is_empty())
    }
}

impl PypiChannel {
    pub fn new(config: &PypiChannelConfig) -> Result<Self, ChannelError> {
        let transport = match std::env::var_os("TWINE_CERT") {
            Some(path) => {
                let tls = tls_config(Path::new(&path)).map_err(|reason| ChannelError::Invalid {
                    channel: "PyPI".into(),
                    reason,
                })?;
                UreqTransport::with_tls(tls)
            }
            None => UreqTransport::new(),
        };
        Self::with_transport(config, Box::new(transport), env_token().as_deref())
    }

    /// The same protocol can be exercised against a scripted transport.
    pub fn with_transport(
        config: &PypiChannelConfig,
        http: Box<dyn HttpTransport>,
        token: Option<&str>,
    ) -> Result<Self, ChannelError> {
        let invalid = |reason: &str| ChannelError::Invalid {
            channel: "PyPI".into(),
            reason: reason.into(),
        };
        if let Some(problem) =
            crucible_codegen_common::metadata::pypi_url_problem(&config.repository)
        {
            return Err(invalid(&problem));
        }
        let upload = secure_url(&config.repository).ok_or_else(|| {
            invalid("the upload URL must use HTTPS and contain no credentials, query, or fragment")
        })?;
        let name = &config.package;
        if !name.starts_with(|c: char| c.is_ascii_alphanumeric())
            || !name.ends_with(|c: char| c.is_ascii_alphanumeric())
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        {
            return Err(invalid("invalid Python distribution name"));
        }
        let mut oidc = upload.join("/").expect("HTTPS has an origin");
        match canonical_host(upload.as_str()).as_deref() {
            Some("pypi.org" | "upload.pypi.org") => {
                oidc = Url::parse("https://pypi.org/").unwrap();
            }
            Some("test.pypi.org") => oidc = Url::parse("https://test.pypi.org/").unwrap(),
            _ => {}
        }
        let warehouse = matches!(oidc.host_str(), Some("pypi.org" | "test.pypi.org"));
        let package = normalize(name);
        let index = if warehouse {
            oidc.join(&format!("pypi/{package}/json")).unwrap()
        } else {
            let mut base = upload.clone();
            let path = base.path().trim_end_matches('/');
            let parent = path.rsplit_once('/').map_or("", |(parent, _)| parent);
            let path = format!("{parent}/simple/{package}/");
            base.set_path(&path);
            base
        };
        // The upload token can also read a private index on the same origin.
        let read_auth = if warehouse {
            None
        } else {
            token.and_then(|token| {
                Credential::basic(
                    &upload,
                    &base64::engine::general_purpose::STANDARD
                        .encode(format!("{}:{token}", token_username())),
                )
            })
        };
        Ok(Self {
            upload,
            index,
            oidc,
            package,
            warehouse,
            read_auth,
            http,
        })
    }

    fn unreadable(&self, reason: impl Into<String>) -> ChannelError {
        ChannelError::Unreadable {
            channel: self.describe(),
            reason: reason.into(),
        }
    }

    fn publish_error(&self, reason: impl Into<String>) -> ChannelError {
        ChannelError::Publish {
            channel: self.describe(),
            reason: reason.into(),
        }
    }

    fn distribution(
        &self,
        base: &Url,
        filename: String,
        url: &str,
        sha256: Option<String>,
        yanked: bool,
    ) -> Option<Distribution> {
        let (package, version) = if let Some(wheel) = filename.strip_suffix(".whl") {
            let mut parts = wheel.split('-');
            (parts.next()?, parts.next()?)
        } else {
            filename.strip_suffix(".tar.gz")?.rsplit_once('-')?
        };
        if normalize(package) != self.package {
            return None;
        }
        let version: Version = match version.split('.').count() {
            1 => format!("{version}.0.0").parse().ok()?,
            2 => format!("{version}.0").parse().ok()?,
            _ => version.parse().ok()?,
        };
        if !version.pre.is_empty() || !version.build.is_empty() {
            return None;
        }
        let mut url = base.join(url).ok()?;
        let fragment = url
            .fragment()
            .and_then(|value| value.strip_prefix("sha256="));
        let sha256 = sha256.or_else(|| fragment.map(str::to_owned));
        url.set_fragment(None);
        Some(Distribution {
            version,
            filename,
            url,
            sha256,
            yanked,
        })
    }

    fn index(&self) -> Result<Vec<Distribution>, ChannelError> {
        let accept = if self.warehouse {
            "application/json"
        } else {
            "application/vnd.pypi.simple.v1+json, text/html;q=0.5"
        };
        let (response, base) = http::get_with_url(
            &*self.http,
            &self.index,
            accept,
            self.read_auth.as_ref(),
            INDEX_LIMIT,
        )
        .map_err(|error| self.unreadable(error))?;
        match response.status {
            404 => return Ok(Vec::new()),
            200 => {}
            status => return Err(self.unreadable(format!("index returned HTTP {status}"))),
        }
        if !self.warehouse
            && response
                .body
                .iter()
                .copied()
                .find(|c| !c.is_ascii_whitespace())
                == Some(b'<')
        {
            return self.html_index(&base, &response.body);
        }
        let files = if self.warehouse {
            let metadata: WarehouseIndex = serde_json::from_slice(&response.body)
                .map_err(|error| self.unreadable(format!("invalid PyPI JSON: {error}")))?;
            metadata.releases.into_values().flatten().collect()
        } else {
            let metadata: SimpleIndex = serde_json::from_slice(&response.body)
                .map_err(|error| self.unreadable(format!("invalid Simple API JSON: {error}")))?;
            metadata.files
        };
        Ok(files
            .into_iter()
            .filter_map(|entry| {
                let yanked = entry.yanked();
                self.distribution(
                    &base,
                    entry.filename,
                    &entry.url,
                    entry.hashes.get("sha256").cloned(),
                    yanked,
                )
            })
            .collect())
    }

    fn html_index(&self, base: &Url, bytes: &[u8]) -> Result<Vec<Distribution>, ChannelError> {
        let html = std::str::from_utf8(bytes)
            .map_err(|_| self.unreadable("Simple API HTML is not UTF-8"))?;
        let document = Html::parse_document(html);
        let selector = Selector::parse("a[href]").expect("static selector");
        Ok(document
            .select(&selector)
            .filter_map(|link| {
                let url = link.attr("href")?;
                let filename = link.text().collect::<String>().trim().to_owned();
                self.distribution(
                    base,
                    filename,
                    url,
                    None,
                    link.attr("data-yanked").is_some(),
                )
            })
            .collect())
    }

    fn download(&self, url: &Url) -> Result<Vec<u8>, ChannelError> {
        if !url.username().is_empty() || url.password().is_some() {
            return Err(self.unreadable("distribution URL carries credentials"));
        }
        let response = http::get(
            &*self.http,
            url,
            "*/*",
            self.read_auth.as_ref(),
            ARTIFACT_LIMIT,
        )
        .map_err(|error| self.unreadable(error))?;
        if response.status != 200 {
            return Err(self.unreadable(format!(
                "distribution download returned HTTP {}",
                response.status
            )));
        }
        Ok(response.body)
    }

    fn hash(&self, distribution: &Distribution) -> Result<String, ChannelError> {
        if let Some(hash) = &distribution.sha256 {
            if hash.len() != 64 || !hash.bytes().all(|c| c.is_ascii_hexdigit()) {
                return Err(self.unreadable("index contains an invalid SHA-256"));
            }
            Ok(hash.to_ascii_lowercase())
        } else {
            Ok(sha256_bytes(&self.download(&distribution.url)?))
        }
    }

    fn latest_except(&self, except: Option<&Version>) -> Result<Option<ReleaseRef>, ChannelError> {
        // Yanked distributions still reserve their version. Within that
        // version, use an unyanked artifact when one is available.
        self.index()?
            .into_iter()
            .filter(|file| except != Some(&file.version))
            .max_by(|a, b| {
                (
                    &a.version,
                    !a.yanked,
                    a.filename.ends_with(".whl"),
                    &a.filename,
                )
                    .cmp(&(
                        &b.version,
                        !b.yanked,
                        b.filename.ends_with(".whl"),
                        &b.filename,
                    ))
            })
            .map(|file| {
                Ok(ReleaseRef {
                    artifact: format!("sha256:{}", self.hash(&file)?),
                    version: file.version,
                    locator: file.url.to_string(),
                })
            })
            .transpose()
    }

    fn bundle(
        &self,
        version: &Version,
        archive: &Path,
    ) -> Result<(tempfile::TempDir, Vec<PathBuf>), ChannelError> {
        let error = |reason: String| ChannelError::Artifact {
            channel: self.describe(),
            path: archive.to_owned(),
            reason,
        };
        let temp = tempfile::tempdir().map_err(|err| error(err.to_string()))?;
        extract_tree_archive(archive, temp.path()).map_err(|err| error(err.to_string()))?;
        let files =
            crate::archive::package_files(temp.path()).map_err(|err| error(err.to_string()))?;
        if files.len() != 2
            || files.iter().any(|file| {
                file.path.contains('/')
                    || !file
                        .path
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
                    || self
                        .distribution(&self.index, file.path.clone(), "", None, false)
                        .is_none_or(|dist| &dist.version != version)
            })
            || files
                .iter()
                .filter(|file| file.path.ends_with(".whl"))
                .count()
                != 1
            || files
                .iter()
                .filter(|file| file.path.ends_with(".tar.gz"))
                .count()
                != 1
        {
            return Err(error("expected one wheel and one sdist".into()));
        }
        Ok((temp, files.into_iter().map(|file| file.absolute).collect()))
    }

    fn upload_files(
        &self,
        version: &Version,
        files: Vec<PathBuf>,
    ) -> Result<Vec<PathBuf>, ChannelError> {
        let remote = self.index()?;
        let mut missing = Vec::new();
        for file in files {
            let filename = file
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default();
            if let Some(existing) = remote
                .iter()
                .find(|remote| &remote.version == version && remote.filename == filename)
            {
                let local =
                    sha256_file(&file).map_err(|error| self.publish_error(error.to_string()))?;
                if local != self.hash(existing)? {
                    return Err(self.publish_error(format!(
                        "{filename} already exists with a different SHA-256"
                    )));
                }
            } else {
                missing.push(file);
            }
        }
        Ok(missing)
    }

    fn trusted_token(&self) -> Result<String, ChannelError> {
        let request_url = std::env::var("ACTIONS_ID_TOKEN_REQUEST_URL").ok();
        let request_token = std::env::var("ACTIONS_ID_TOKEN_REQUEST_TOKEN").ok();
        let (Some(request_url), Some(request_token)) = (request_url, request_token) else {
            return Err(self.publish_error(
                "set TWINE_PASSWORD or PYPI_TOKEN, or configure GitHub Actions Trusted Publishing",
            ));
        };
        self.exchange_token(&request_url, &request_token)
    }

    fn exchange_token(
        &self,
        request_url: &str,
        request_token: &str,
    ) -> Result<String, ChannelError> {
        let mut request_url = Url::parse(request_url)
            .ok()
            .filter(|url| {
                url.scheme() == "https"
                    && url.host_str().is_some()
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.fragment().is_none()
                    && !url.query_pairs().any(|(key, _)| key == "audience")
            })
            .ok_or_else(|| self.publish_error("invalid GitHub Actions OIDC URL"))?;
        let audience_url = self.oidc.join("_/oidc/audience").unwrap();
        let audience = self.oidc_field(&audience_url, None, None, "audience")?;
        request_url
            .query_pairs_mut()
            .append_pair("audience", &audience);
        let identity = self.oidc_field(&request_url, Some(request_token), None, "value")?;
        let mint = self.oidc.join("_/oidc/mint-token").unwrap();
        self.oidc_field(&mint, None, Some(&identity), "token")
    }

    fn upload_command(&self, files: &[PathBuf]) -> CommandLine {
        CommandLine::new("python3")
            .args([
                "-m",
                "twine",
                "upload",
                "--non-interactive",
                "--disable-progress-bar",
                "--repository-url",
            ])
            .arg(self.upload.as_str())
            .arg("--config-file")
            .arg(".pypirc")
            .args(
                files
                    .iter()
                    .filter_map(|file| file.file_name().and_then(|name| name.to_str())),
            )
    }

    fn oidc_field(
        &self,
        url: &Url,
        bearer: Option<&str>,
        identity: Option<&str>,
        field: &str,
    ) -> Result<String, ChannelError> {
        let body = identity.map(|token| serde_json::json!({"token": token}).to_string());
        let response = self
            .http
            .exchange(url, bearer, body.as_deref())
            .map_err(|reason| {
                self.publish_error(format!(
                    "Trusted Publishing could not obtain {field}: {reason}"
                ))
            })?;
        serde_json::from_slice::<serde_json::Value>(&response)
            .ok()
            .and_then(|value| value[field].as_str().filter(|value| !value.is_empty()).map(str::to_owned))
            .ok_or_else(|| self.publish_error(format!("Trusted Publishing returned no {field} (check the publisher and workflow permissions)")))
    }
}

impl Channel for PypiChannel {
    fn describe(&self) -> String {
        format!("PyPI {} ({})", self.package, http::display(&self.upload))
    }

    fn latest(&self) -> Result<Option<ReleaseRef>, ChannelError> {
        self.latest_except(None)
    }

    fn latest_before_partial(&self, version: &Version) -> Result<Option<ReleaseRef>, ChannelError> {
        self.latest_except(Some(version))
    }

    fn read_release(&self, release: &ReleaseRef) -> Result<LastRelease, ChannelError> {
        let url = Url::parse(&release.locator)
            .map_err(|_| self.unreadable("invalid distribution URL"))?;
        let bytes = self.download(&url)?;
        if format!("sha256:{}", sha256_bytes(&bytes)) != release.artifact {
            return Err(self.unreadable("the distribution does not match the index SHA-256"));
        }
        let mut files = if bytes.starts_with(b"PK") {
            wheel_records(&bytes)
        } else {
            read_tarball_matching(&bytes, RECORD_LIMIT, |path| {
                python_record(path.strip_prefix("src/")?)
            })
        }
        .map_err(|error| self.unreadable(error))?;
        let provenance = files
            .remove(PROVENANCE_FILE)
            .map(|bytes| Provenance::parse(&bytes))
            .transpose()
            .map_err(|error| self.unreadable(error))?;
        let model = files
            .remove(MODEL_FILE)
            .map(String::from_utf8)
            .transpose()
            .map_err(|_| self.unreadable("the released model is not UTF-8"))?;
        Ok(LastRelease {
            version: release.version.clone(),
            artifact: release.artifact.clone(),
            provenance,
            model,
            legacy: None,
        })
    }

    fn check_published(
        &self,
        version: &Version,
        artifact: &Path,
    ) -> Result<Published, ChannelError> {
        let (_temp, files) = self.bundle(version, artifact)?;
        let remote = self.index()?;
        let mut matched = std::collections::BTreeSet::new();
        for entry in remote.iter().filter(|entry| &entry.version == version) {
            let local = files.iter().find(|file| {
                file.file_name().and_then(|name| name.to_str()) == Some(&entry.filename)
            });
            let Some(local) = local else {
                return Ok(Published::DifferentBytes {
                    detail: format!("unexpected distribution {}", entry.filename),
                });
            };
            let digest = sha256_file(local).map_err(|error| self.unreadable(error.to_string()))?;
            if digest != self.hash(entry)? {
                return Ok(Published::DifferentBytes {
                    detail: format!("{} has a different SHA-256", entry.filename),
                });
            }
            matched.insert(&entry.filename);
        }
        Ok(match matched.len() {
            0 => Published::Absent,
            1 => Published::Partial,
            _ => Published::SameBytes,
        })
    }

    fn describe_publish(&self, request: &PublishRequest<'_>) -> Result<Vec<String>, ChannelError> {
        let (_temp, files) = self.bundle(request.version, request.artifact)?;
        let files = self.upload_files(request.version, files)?;
        if files.is_empty() {
            return Ok(Vec::new());
        }
        let command = self.upload_command(&files);
        Ok(vec![format!(
            "{command} (from {}, with an empty .pypirc)",
            request.artifact.display()
        )])
    }

    fn publish(&self, request: &PublishRequest<'_>) -> Result<PublishOutcome, ChannelError> {
        let (temp, files) = self.bundle(request.version, request.artifact)?;
        let files = self.upload_files(request.version, files)?;
        if files.is_empty() {
            return Ok(PublishOutcome {
                detail: "both distributions are already published".into(),
            });
        }
        let (username, token) = match env_token() {
            Some(token) => (token_username(), token),
            None => ("__token__".into(), self.trusted_token()?),
        };
        std::fs::File::create_new(temp.path().join(".pypirc"))
            .map_err(|error| self.publish_error(error.to_string()))?;
        let command = self.upload_command(&files);
        let result = Command::new(&command.program)
            .args(&command.args)
            .current_dir(temp.path())
            .env("NO_COLOR", "1")
            .env("TWINE_USERNAME", &username)
            .env("TWINE_PASSWORD", &token)
            .output()
            .map_err(|error| self.publish_error(format!("could not run Twine: {error}")))?;
        if !result.status.success() {
            let stdout = String::from_utf8_lossy(&result.stdout);
            let stderr = String::from_utf8_lossy(&result.stderr);
            let basic =
                base64::engine::general_purpose::STANDARD.encode(format!("{username}:{token}"));
            let output = format!("{stdout}\n{stderr}")
                .replace(&token, "<redacted>")
                .replace(&basic, "<redacted>");
            let detail: String = output
                .trim()
                .chars()
                .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
                .take(4096)
                .collect();
            return Err(
                self.publish_error(format!("Twine exited with {}:\n{detail}", result.status))
            );
        }
        Ok(PublishOutcome {
            detail: format!("uploaded {} distribution(s)", files.len()),
        })
    }
}

fn tls_config(path: &Path) -> Result<ureq::tls::TlsConfig, String> {
    use ureq::tls::{PemItem, RootCerts, TlsConfig, parse_pem};
    let pem = std::fs::read(path).map_err(|error| format!("cannot read TWINE_CERT: {error}"))?;
    let mut certs = Vec::new();
    for item in parse_pem(&pem) {
        match item.map_err(|error| format!("cannot parse TWINE_CERT: {error}"))? {
            PemItem::Certificate(cert) => certs.push(cert),
            _ => continue,
        }
    }
    if certs.is_empty() {
        return Err("TWINE_CERT contains no certificates".into());
    }
    Ok(TlsConfig::builder()
        .root_certs(RootCerts::new_with_certs(&certs))
        .build())
}

fn secure_url(value: &str) -> Option<Url> {
    Url::parse(value).ok().filter(|url| {
        url.scheme() == "https"
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
    })
}

fn normalize(name: &str) -> String {
    name.split(['-', '_', '.'])
        .filter(|part| !part.is_empty())
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>()
        .join("-")
}

fn token_username() -> String {
    std::env::var("TWINE_USERNAME")
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "__token__".into())
}

fn env_token() -> Option<String> {
    ["TWINE_PASSWORD", "PYPI_TOKEN"]
        .into_iter()
        .filter_map(|key| std::env::var(key).ok())
        .find(|value| !value.is_empty())
}

fn wheel_records(bytes: &[u8]) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|error| format!("invalid wheel: {error}"))?;
    let mut records = BTreeMap::new();
    for index in 0..zip.len() {
        let entry = zip
            .by_index(index)
            .map_err(|error| format!("invalid wheel: {error}"))?;
        let Some(name) = python_record(entry.name()) else {
            continue;
        };
        let name = name.to_owned();
        let mut bytes = Vec::new();
        entry
            .take(RECORD_LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("invalid wheel: {error}"))?;
        if bytes.len() as u64 > RECORD_LIMIT || records.insert(name.clone(), bytes).is_some() {
            return Err(format!("wheel contains an oversized or repeated {name}"));
        }
    }
    Ok(records)
}

fn python_record(path: &str) -> Option<&str> {
    let (module, name @ (PROVENANCE_FILE | MODEL_FILE)) = path.split_once('/')? else {
        return None;
    };
    (!module.is_empty()
        && module
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'))
    .then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::{HttpRequest, HttpResponse};

    struct Simple;
    impl HttpTransport for Simple {
        fn get(&self, request: &HttpRequest<'_>) -> Result<HttpResponse, String> {
            let (status, location, body) = match request.url.as_str() {
                "https://packages.example/team/simple/weather-sdk/" => {
                    assert!(request.authorization.is_some());
                    (
                        302,
                        Some("https://mirror.example/simple/weather-sdk/"),
                        "".into(),
                    )
                }
                "https://mirror.example/simple/weather-sdk/" => {
                    assert!(request.authorization.is_none());
                    let hash = "1".repeat(64);
                    (
                        200,
                        None,
                        format!(
                            r#"
                        <a href="../../dist/weather_sdk-1.2.3.tar.gz#sha256={hash}">weather_sdk-1.2.3.tar.gz</a>
                        <a href="../../dist/weather_sdk-1.2.3-py3-none-any.whl#sha256={hash}">weather_sdk-1.2.3-py3-none-any.whl</a>
                        <a href="../../dist/weather_sdk-1.2.4.tar.gz#sha256={hash}" data-yanked="">weather_sdk-1.2.4.tar.gz</a>
                        <a href="../../dist/weather_sdk-2.0.0rc1.tar.gz#sha256={hash}">weather_sdk-2.0.0rc1.tar.gz</a>
                    "#
                        ),
                    )
                }
                _ => return Err("unexpected request".into()),
            };
            Ok(HttpResponse {
                status,
                location: location.map(str::to_owned),
                body: body.into_bytes(),
            })
        }
    }

    #[test]
    fn simple_html_resolves_relative_links_and_retains_the_latest_yanked_version() {
        let channel = PypiChannel::with_transport(
            &PypiChannelConfig {
                repository: "https://packages.example/team/legacy/".into(),
                package: "Weather.SDK".into(),
            },
            Box::new(Simple),
            Some("read-token"),
        )
        .unwrap();
        let release = channel.latest().unwrap().unwrap();
        assert_eq!(release.version, Version::new(1, 2, 4));
        assert_eq!(
            release.locator,
            "https://mirror.example/dist/weather_sdk-1.2.4.tar.gz"
        );
        assert_eq!(release.artifact, format!("sha256:{}", "1".repeat(64)));
        assert!(channel.read_release(&release).is_err());
    }

    struct Warehouse(Option<serde_json::Value>);
    impl HttpTransport for Warehouse {
        fn get(&self, request: &HttpRequest<'_>) -> Result<HttpResponse, String> {
            assert_eq!(
                request.url.as_str(),
                "https://pypi.org/pypi/weather-sdk/json"
            );
            assert!(request.authorization.is_none());
            Ok(HttpResponse {
                status: if self.0.is_some() { 200 } else { 404 },
                location: None,
                body: self
                    .0
                    .as_ref()
                    .map_or_else(Vec::new, |body| serde_json::to_vec(body).unwrap()),
            })
        }
    }

    #[test]
    fn public_upload_host_reads_the_public_json_api_without_upload_credentials() {
        let channel = PypiChannel::with_transport(
            &PypiChannelConfig {
                repository: "https://upload.pypi.org/legacy/".into(),
                package: "weather_sdk".into(),
            },
            Box::new(Warehouse(None)),
            Some("upload-token"),
        )
        .unwrap();
        assert!(channel.latest().unwrap().is_none());
    }

    #[test]
    fn warehouse_json_uses_release_digests_and_prefers_an_unyanked_artifact() {
        let hash = "c".repeat(64);
        let entry = |filename: &str, yanked| {
            serde_json::json!({
                "filename": filename,
                "url": format!("https://files.example/{filename}"),
                "digests": {"sha256": &hash},
                "yanked": yanked,
            })
        };
        let channel = PypiChannel::with_transport(
            &PypiChannelConfig {
                repository: "https://upload.pypi.org/legacy/".into(),
                package: "weather_sdk".into(),
            },
            Box::new(Warehouse(Some(serde_json::json!({"releases": {
                "1.2.3": [entry("weather_sdk-1.2.3-py3-none-any.whl", false)],
                "1.2.4": [
                    entry("weather_sdk-1.2.4-py3-none-any.whl", true),
                    entry("weather_sdk-1.2.4.tar.gz", false),
                ],
            }})))),
            Some("upload-token"),
        )
        .unwrap();
        let latest = channel.latest().unwrap().unwrap();
        assert_eq!(latest.version, Version::new(1, 2, 4));
        assert!(latest.locator.ends_with("weather_sdk-1.2.4.tar.gz"));
        assert_eq!(latest.artifact, format!("sha256:{hash}"));
    }

    #[test]
    fn publishing_refuses_different_bytes_and_unexpected_distribution_names() {
        let dir = tempfile::tempdir().unwrap();
        let files = dir.path().join("files");
        std::fs::create_dir(&files).unwrap();
        let wheel = "weather_sdk-1.2.3-py3-none-any.whl";
        std::fs::write(files.join(wheel), "tested wheel bytes").unwrap();
        std::fs::write(files.join("weather_sdk-1.2.3.tar.gz"), "tested sdist bytes").unwrap();
        let bundle = dir.path().join("bundle.tar");
        crate::archive::write_tree_archive(&files, &bundle).unwrap();
        let version = Version::new(1, 2, 3);
        let request = PublishRequest {
            sdk: "python",
            version: &version,
            artifact: &bundle,
            source_commit: None,
            package: Some("weather-sdk"),
        };
        for (filename, detail) in [
            (wheel, "has a different SHA-256"),
            (
                "weather_sdk-1.2.3-py2-none-any.whl",
                "unexpected distribution",
            ),
        ] {
            let channel = PypiChannel::with_transport(
                &PypiChannelConfig {
                    repository: "https://upload.pypi.org/legacy/".into(),
                    package: "weather-sdk".into(),
                },
                Box::new(Warehouse(Some(serde_json::json!({"releases": {"1.2.3": [{
                    "filename": filename,
                    "url": format!("https://files.example/{filename}"),
                    "digests": {"sha256": "c".repeat(64)},
                }]}})))),
                None,
            )
            .unwrap();
            assert!(
                matches!(channel.check_published(&version, &bundle).unwrap(),
                Published::DifferentBytes { detail: message } if message.contains(detail))
            );
            if filename == wheel {
                let error = channel.describe_publish(&request).unwrap_err();
                assert!(
                    error
                        .to_string()
                        .contains("already exists with a different SHA-256")
                );
            }
        }
    }
}
