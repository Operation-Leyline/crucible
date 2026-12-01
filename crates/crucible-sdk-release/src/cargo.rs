//! Cargo sparse registry releases. The index checksum identifies the archive.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crucible_codegen_common::metadata::{cargo_registry_name_problem, is_public_cargo_registry};
use semver::Version;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::archive::{extract_tree_archive, sha256_bytes, sha256_file};
use crate::channel::{Channel, ChannelError, PublishOutcome, PublishRequest, Published};
use crate::command::{CommandLine, CommandRunner, SystemRunner};
use crate::http::{self, Credential, HttpTransport, UreqTransport};
use crate::provenance::{MODEL_FILE, PROVENANCE_FILE, Provenance};
use crate::release::{LastRelease, ReleaseRef};

const MAX_DOWNLOAD: u64 = 64 << 20;
const CRATES_IO_INDEX: &str = "https://index.crates.io/";
const OIDC_ENDPOINT: &str = "https://crates.io/api/v1/trusted_publishing/tokens";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CargoChannelConfig {
    pub registry: String,
    pub package: String,
    /// The alternative registry's index, frozen when the plan is written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<String>,
}

impl CargoChannelConfig {
    pub fn is_public(&self) -> bool {
        is_public_cargo_registry(&self.registry)
    }

    pub fn index_variable(&self) -> String {
        format!(
            "CARGO_REGISTRIES_{}_INDEX",
            self.registry.to_ascii_uppercase().replace('-', "_")
        )
    }

    fn token_variable(&self) -> String {
        if self.is_public() {
            "CARGO_REGISTRY_TOKEN".into()
        } else {
            format!(
                "CARGO_REGISTRIES_{}_TOKEN",
                self.registry.to_ascii_uppercase().replace('-', "_")
            )
        }
    }
}

pub struct CargoChannel {
    config: CargoChannelConfig,
    index: Url,
    http: Box<dyn HttpTransport>,
    runner: Box<dyn CommandRunner>,
    token: Option<String>,
}

#[derive(Deserialize)]
struct IndexEntry {
    name: String,
    vers: Version,
    cksum: String,
}

#[derive(Deserialize)]
struct IndexConfig {
    dl: String,
    api: Option<String>,
}

fn https(text: &str) -> Option<Url> {
    Url::parse(text).ok().filter(|url| {
        url.scheme() == "https"
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
    })
}

fn crates_io_host(host: &str) -> bool {
    let host = host.trim_end_matches('.');
    host == "crates.io" || host.ends_with(".crates.io")
}

fn name_valid(name: &str) -> bool {
    name.as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn prefix(name: &str) -> String {
    match name.len() {
        1 => "1".into(),
        2 => "2".into(),
        3 => format!("3/{}", &name[..1]),
        _ => format!("{}/{}", &name[..2], &name[2..4]),
    }
}

impl CargoChannel {
    pub fn new(config: &CargoChannelConfig) -> Result<Self, ChannelError> {
        let transport = match std::env::var_os("CARGO_HTTP_CAINFO") {
            Some(path) => UreqTransport::with_tls(
                http::tls_config(Path::new(&path), "CARGO_HTTP_CAINFO").map_err(|reason| {
                    ChannelError::Invalid {
                        channel: "Cargo registry".into(),
                        reason,
                    }
                })?,
            ),
            None => UreqTransport::new(),
        };
        Self::with_transport(
            config,
            Box::new(transport),
            Box::new(SystemRunner),
            std::env::var(config.token_variable())
                .ok()
                .filter(|token| !token.trim().is_empty()),
        )
    }

    fn with_transport(
        config: &CargoChannelConfig,
        http: Box<dyn HttpTransport>,
        runner: Box<dyn CommandRunner>,
        token: Option<String>,
    ) -> Result<Self, ChannelError> {
        let invalid = |reason: &str| ChannelError::Invalid {
            channel: "Cargo registry".into(),
            reason: reason.into(),
        };
        if let Some(problem) = cargo_registry_name_problem(&config.registry) {
            return Err(invalid(problem));
        }
        if !name_valid(&config.package) {
            return Err(invalid("invalid crate name"));
        }
        let index = match (config.is_public(), config.index.as_deref()) {
            (true, None) => CRATES_IO_INDEX,
            (false, Some(index)) => index.strip_prefix("sparse+").unwrap_or(index),
            _ => {
                return Err(invalid(
                    "configure an HTTPS sparse index for an alternative registry",
                ));
            }
        };
        let index = https(&format!("{}/", index.trim_end_matches('/')))
            .filter(|url| url.query().is_none())
            .ok_or_else(|| invalid("the sparse index must be a credential-free HTTPS URL"))?;
        if !config.is_public() && index.host_str().is_some_and(crates_io_host) {
            return Err(invalid(
                "use the crates-io registry name for the public index",
            ));
        }
        Ok(Self {
            config: config.clone(),
            index,
            http,
            runner,
            token,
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

    fn artifact_error(&self, path: &Path, reason: impl Into<String>) -> ChannelError {
        ChannelError::Artifact {
            channel: self.describe(),
            path: path.to_owned(),
            reason: reason.into(),
        }
    }

    fn get(&self, url: &Url, accept: &str) -> Result<http::HttpResponse, ChannelError> {
        let credential = (!self.config.is_public())
            .then_some(self.token.as_deref())
            .flatten()
            .and_then(|token| Credential::raw(&self.index, token));
        http::get(&*self.http, url, accept, credential.as_ref(), MAX_DOWNLOAD)
            .map_err(|reason| self.unreadable(reason))
    }

    fn entries(&self) -> Result<Vec<IndexEntry>, ChannelError> {
        let name = self.config.package.to_ascii_lowercase();
        let url = self
            .index
            .join(&format!("{}/{name}", prefix(&name)))
            .unwrap();
        let response = self.get(&url, "text/plain")?;
        match response.status {
            404 => return Ok(Vec::new()),
            200 => {}
            status => return Err(self.unreadable(format!("sparse index returned HTTP {status}"))),
        }
        let body = std::str::from_utf8(&response.body)
            .map_err(|_| self.unreadable("sparse index entry is not UTF-8"))?;
        let mut versions = std::collections::BTreeSet::new();
        body.lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                let entry: IndexEntry = serde_json::from_str(line)
                    .map_err(|_| self.unreadable("invalid sparse index entry"))?;
                if !entry.name.eq_ignore_ascii_case(&self.config.package)
                    || entry.cksum.len() != 64
                    || !entry.cksum.bytes().all(|byte| byte.is_ascii_hexdigit())
                    || !versions.insert(entry.vers.clone())
                {
                    return Err(self.unreadable("invalid or duplicate sparse index entry"));
                }
                Ok(entry)
            })
            .collect()
    }

    fn index_config(&self) -> Result<IndexConfig, ChannelError> {
        let response = self.get(&self.index.join("config.json").unwrap(), "application/json")?;
        if response.status != 200 {
            return Err(self.unreadable(format!("index config returned HTTP {}", response.status)));
        }
        serde_json::from_slice(&response.body).map_err(|_| self.unreadable("invalid index config"))
    }

    fn download_url(&self, entry: &IndexEntry) -> Result<Url, ChannelError> {
        let dl = self.index_config()?.dl;
        let name = &entry.name;
        let version = entry.vers.to_string();
        let url = if [
            "{crate}",
            "{version}",
            "{prefix}",
            "{lowerprefix}",
            "{sha256-checksum}",
        ]
        .iter()
        .any(|marker| dl.contains(marker))
        {
            dl.replace("{crate}", name)
                .replace("{version}", &version)
                .replace("{prefix}", &prefix(name))
                .replace("{lowerprefix}", &prefix(&name.to_ascii_lowercase()))
                .replace("{sha256-checksum}", &entry.cksum)
        } else {
            format!("{}/{name}/{version}/download", dl.trim_end_matches('/'))
        };
        https(&url).ok_or_else(|| self.unreadable("crate download must use HTTPS"))
    }

    fn command(&self, action: &str) -> CommandLine {
        CommandLine::new("cargo")
            // Cargo can discover an underscore alias from the environment for a
            // hyphenated name. The command already pins the selected index.
            .env_remove(self.config.index_variable())
            .env_remove("ACTIONS_ID_TOKEN_REQUEST_URL")
            .env_remove("ACTIONS_ID_TOKEN_REQUEST_TOKEN")
            .args([
                action,
                "--no-verify",
                "--allow-dirty",
                "--registry",
                &self.config.registry,
            ])
            .arg("--config")
            .arg(format!(
                "registries.{}.index={}",
                self.config.registry,
                serde_json::json!(format!("sparse+{}", self.index)),
            ))
            .arg("--config")
            .arg(format!(
                "registries.{}.credential-provider=\"cargo:token\"",
                self.config.registry
            ))
    }

    /// Package the release tree outside its Git checkout and validate the archive.
    pub fn package_tree(
        &self,
        tree: &Path,
        version: &str,
        dest: &Path,
    ) -> Result<String, ChannelError> {
        let dir = self.stage(tree)?;
        let source = dir.path().join("source");
        let version_output = self
            .runner
            .run(&CommandLine::new("cargo").arg("--version").cwd(&source))
            .map_err(|error| self.artifact_error(tree, error.to_string()))?;
        if !version_output.success {
            return Err(self.artifact_error(tree, "cargo --version failed"));
        }
        let bytes = self.package_bytes(&source, tree, version, false)?;
        verify_crate(&bytes, &self.config.package, version)
            .map_err(|reason| self.artifact_error(dest, reason))?;
        fs::write(dest, bytes).map_err(|error| self.artifact_error(dest, error.to_string()))?;
        Ok(String::from_utf8_lossy(&version_output.stdout)
            .trim()
            .to_owned())
    }

    fn stage(&self, tree: &Path) -> Result<tempfile::TempDir, ChannelError> {
        let dir =
            tempfile::tempdir().map_err(|error| self.artifact_error(tree, error.to_string()))?;
        extract_tree_archive(tree, &dir.path().join("source"))
            .map_err(|error| self.artifact_error(tree, error.to_string()))?;
        Ok(dir)
    }

    fn package_command(&self, locked: bool) -> CommandLine {
        let command = self.command("package").args(["--target-dir", "../target"]);
        if locked {
            command.arg("--locked")
        } else {
            command
        }
    }

    fn package_bytes(
        &self,
        source: &Path,
        tree: &Path,
        version: &str,
        locked: bool,
    ) -> Result<Vec<u8>, ChannelError> {
        let command = self.package_command(locked).cwd(source);
        let output = self
            .runner
            .run(&command)
            .map_err(|error| self.artifact_error(tree, error.to_string()))?;
        if !output.success {
            let stderr = output.stderr_text();
            let reason = match &self.token {
                Some(token) => stderr.replace(token, "<redacted>"),
                None => stderr,
            };
            return Err(self.artifact_error(tree, format!("cargo package failed: {reason}")));
        }
        let filename = format!("{}-{version}.crate", self.config.package);
        fs::read(source.join("../target/package").join(filename))
            .map_err(|error| self.artifact_error(tree, error.to_string()))
    }

    fn trusted_token(
        &self,
        request_url: &str,
        request_token: &str,
    ) -> Result<String, ChannelError> {
        let mut url = https(request_url)
            .ok_or_else(|| self.publish_error("invalid GitHub Actions OIDC URL"))?;
        url.query_pairs_mut().append_pair("audience", "crates.io");
        let identity = self.exchange(&url, Some(request_token), None, "value")?;
        let body = serde_json::json!({"jwt": identity}).to_string();
        self.exchange(
            &Url::parse(OIDC_ENDPOINT).unwrap(),
            None,
            Some(&body),
            "token",
        )
    }

    fn upload(
        &self,
        directory: &Path,
        env: impl Fn(&str) -> Option<String>,
    ) -> Result<(), ChannelError> {
        let minted = if self.config.is_public() && self.token.is_none() {
            let url = env("ACTIONS_ID_TOKEN_REQUEST_URL");
            let token = env("ACTIONS_ID_TOKEN_REQUEST_TOKEN");
            match (url.as_deref(), token.as_deref()) {
                (Some(url), Some(token)) if !url.trim().is_empty() && !token.trim().is_empty() => {
                    Some(self.trusted_token(url, token)?)
                }
                _ => None,
            }
        } else {
            None
        };
        let token = minted.as_ref().or(self.token.as_ref());
        let mut command = self.command("publish").arg("--locked").cwd(directory);
        if let Some(token) = token {
            command = command.env(self.config.token_variable(), token);
        }
        let output = self.runner.run(&command);
        drop(command);
        if let Some(token) = &minted {
            // A token that cannot be revoked expires on the registry.
            let _ = self.http.revoke(&Url::parse(OIDC_ENDPOINT).unwrap(), token);
        }
        let output = output.map_err(|error| self.publish_error(error.to_string()))?;
        if output.success {
            return Ok(());
        }
        let mut detail = output.stderr_text();
        if let Some(token) = token {
            detail = detail.replace(token, "<redacted>");
        } else {
            // Cargo can load its own credentials. Crucible cannot redact those.
            detail.clear();
        }
        if detail.is_empty() {
            let status = output.code.map_or_else(
                || "without an exit code".into(),
                |code| format!("with exit code {code}"),
            );
            return Err(self.publish_error(format!(
                "cargo publish failed {status}; check the registry configuration and {}",
                self.config.token_variable()
            )));
        }
        Err(self.publish_error(format!("cargo publish failed: {detail}")))
    }

    fn exchange(
        &self,
        url: &Url,
        bearer: Option<&str>,
        json: Option<&str>,
        field: &str,
    ) -> Result<String, ChannelError> {
        let bytes = self
            .http
            .exchange(url, bearer, json)
            .map_err(|reason| self.publish_error(reason))?;
        serde_json::from_slice::<serde_json::Value>(&bytes)
            .ok()
            .and_then(|value| {
                value[field]
                    .as_str()
                    .filter(|token| !token.trim().is_empty())
                    .map(str::to_owned)
            })
            .ok_or_else(|| self.publish_error("OIDC response did not contain a token"))
    }
}

pub fn cargo_tree_path(artifact: &Path) -> PathBuf {
    artifact.with_file_name("package.tar")
}

/// Check the provenance files Cargo included in a release archive.
pub fn verify_crate(
    bytes: &[u8],
    package: &str,
    version: &str,
) -> Result<(Provenance, String), String> {
    let mut files = crate_files(bytes, package, version, &[PROVENANCE_FILE, MODEL_FILE])?;
    let provenance = files
        .remove(PROVENANCE_FILE)
        .ok_or("crate is missing crucible.json")?;
    let model = files
        .remove(MODEL_FILE)
        .ok_or("crate is missing crucible-model.json")?;
    Ok((
        Provenance::parse(&provenance)?,
        String::from_utf8(model).map_err(|_| "crucible-model.json is not UTF-8")?,
    ))
}

fn crate_files(
    bytes: &[u8],
    package: &str,
    version: &str,
    wanted: &[&str],
) -> Result<std::collections::BTreeMap<String, Vec<u8>>, String> {
    crate::archive::read_tarball_matching_root(
        bytes,
        32 << 20,
        Some(&format!("{package}-{version}")),
        |path| wanted.contains(&path).then_some(path),
    )
}

impl Channel for CargoChannel {
    fn describe(&self) -> String {
        format!("Cargo {} on {}", self.config.package, self.config.registry)
    }

    fn latest(&self) -> Result<Option<ReleaseRef>, ChannelError> {
        // A yanked release still reserves its version.
        self.entries()?
            .into_iter()
            .filter(|entry| entry.vers.pre.is_empty())
            .max_by(|a, b| a.vers.cmp(&b.vers))
            .map(|entry| {
                let locator = self.download_url(&entry)?.to_string();
                Ok(ReleaseRef {
                    version: entry.vers,
                    artifact: entry.cksum,
                    locator,
                })
            })
            .transpose()
    }

    fn read_release(&self, release: &ReleaseRef) -> Result<LastRelease, ChannelError> {
        let url =
            https(&release.locator).ok_or_else(|| self.unreadable("invalid crate download URL"))?;
        let response = self.get(&url, "application/octet-stream")?;
        if response.status != 200
            || !sha256_bytes(&response.body).eq_ignore_ascii_case(&release.artifact)
        {
            return Err(self.unreadable(format!(
                "{} download failed or differs from the sparse index checksum (HTTP {})",
                release.version, response.status
            )));
        }
        let (provenance, model) = verify_crate(
            &response.body,
            &self.config.package,
            &release.version.to_string(),
        )
        .map_err(|reason| self.unreadable(reason))?;
        Ok(LastRelease {
            version: release.version.clone(),
            artifact: release.artifact.clone(),
            provenance: Some(provenance),
            model: Some(model),
            legacy: None,
        })
    }

    fn check_published(
        &self,
        version: &Version,
        artifact: &Path,
    ) -> Result<Published, ChannelError> {
        let Some(entry) = self
            .entries()?
            .into_iter()
            .find(|entry| &entry.vers == version)
        else {
            return Ok(Published::Absent);
        };
        let checksum = sha256_file(artifact)
            .map_err(|error| self.artifact_error(artifact, error.to_string()))?;
        Ok(if entry.cksum.eq_ignore_ascii_case(&checksum) {
            Published::SameBytes
        } else {
            Published::DifferentBytes {
                detail: format!(
                    "sparse index checksum for {version} differs from the tested .crate"
                ),
            }
        })
    }

    fn describe_publish(&self, request: &PublishRequest<'_>) -> Result<Vec<String>, ChannelError> {
        let tree = cargo_tree_path(request.artifact);
        Ok(vec![
            format!(
                "extract {} into a temporary directory and copy Cargo.lock from the tested crate",
                tree.display()
            ),
            self.package_command(true).to_string(),
            self.command("publish").arg("--locked").to_string(),
        ])
    }

    fn publish(&self, request: &PublishRequest<'_>) -> Result<PublishOutcome, ChannelError> {
        if !self.config.is_public() {
            self.index_config()?
                .api
                .as_deref()
                .and_then(https)
                .filter(|api| api.host_str().is_some_and(|host| !crates_io_host(host)))
                .ok_or_else(|| {
                    self.publish_error(
                        "the index must advertise an alternative HTTPS publishing API",
                    )
                })?;
        }
        let tree = cargo_tree_path(request.artifact);
        let dir = self.stage(&tree)?;
        let source = dir.path().join("source");
        let bytes = fs::read(request.artifact)
            .map_err(|error| self.artifact_error(request.artifact, error.to_string()))?;
        let version = request.version.to_string();
        let mut files = crate_files(&bytes, &self.config.package, &version, &["Cargo.lock"])
            .map_err(|reason| self.artifact_error(request.artifact, reason))?;
        let lock = files
            .remove("Cargo.lock")
            .ok_or_else(|| self.artifact_error(request.artifact, "crate is missing Cargo.lock"))?;
        fs::write(source.join("Cargo.lock"), lock)
            .map_err(|error| self.artifact_error(&tree, error.to_string()))?;
        let candidate = self.package_bytes(&source, &tree, &version, true)?;
        if sha256_bytes(&candidate) != sha256_bytes(&bytes) {
            return Err(self.publish_error(
                "the repackaged crate does not match the tested checksum; use the same Cargo version as the build job",
            ));
        }
        self.upload(&source, |name| std::env::var(name).ok())?;
        for attempt in 0..12 {
            if attempt > 0 {
                std::thread::sleep(Duration::from_secs(5));
            }
            match self.check_published(request.version, request.artifact)? {
                Published::SameBytes => {
                    return Ok(PublishOutcome {
                        detail: format!(
                            "published {} {} with the tested checksum",
                            self.config.package, request.version
                        ),
                    });
                }
                Published::DifferentBytes { detail } => return Err(self.publish_error(detail)),
                _ => {}
            }
        }
        Err(self.publish_error(
            "cargo publish completed but the version is missing from the sparse index",
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::io;

    use flate2::Compression;
    use flate2::write::GzEncoder;

    use super::{CargoChannel, CargoChannelConfig, OIDC_ENDPOINT, prefix, verify_crate};
    use crate::archive::{sha256_bytes, write_tree_archive};
    use crate::channel::{Channel, PublishRequest, Published};
    use crate::command::{CommandLine, CommandOutput, CommandRunner};
    use crate::http::{HttpRequest, HttpResponse, HttpTransport};
    use url::Url;

    fn config() -> CargoChannelConfig {
        CargoChannelConfig {
            registry: "company".into(),
            package: "weather".into(),
            index: Some("sparse+https://registry.example/index/".into()),
        }
    }

    struct Http {
        responses: RefCell<VecDeque<(&'static str, Option<&'static str>, HttpResponse)>>,
        revoked: RefCell<Vec<String>>,
    }

    impl HttpTransport for Http {
        fn get(&self, request: &HttpRequest<'_>) -> Result<HttpResponse, String> {
            let (url, auth, response) = self
                .responses
                .borrow_mut()
                .pop_front()
                .expect("unexpected HTTP request");
            assert_eq!(request.url.as_str(), url);
            assert_eq!(request.authorization, auth);
            Ok(response)
        }

        fn revoke(&self, url: &Url, token: &str) -> Result<(), String> {
            assert_eq!(url.as_str(), OIDC_ENDPOINT);
            self.revoked.borrow_mut().push(token.into());
            Ok(())
        }

        fn exchange(
            &self,
            url: &Url,
            bearer: Option<&str>,
            json: Option<&str>,
        ) -> Result<Vec<u8>, String> {
            if url.as_str() == OIDC_ENDPOINT {
                assert_eq!(bearer, None);
                assert_eq!(json, Some(r#"{"jwt":"identity"}"#));
                Ok(br#"{"token":"short-lived"}"#.to_vec())
            } else {
                assert_eq!(
                    url.as_str(),
                    "https://actions.example/identity?job=test&audience=crates.io"
                );
                assert_eq!(bearer, Some("actions-token"));
                assert_eq!(json, None);
                Ok(br#"{"value":"identity"}"#.to_vec())
            }
        }
    }

    struct Runner;
    impl CommandRunner for Runner {
        fn run(&self, command: &CommandLine) -> io::Result<CommandOutput> {
            assert_eq!(command.program, "cargo");
            if command.args[0] == "package" {
                assert!(command.args.iter().any(|value| value == "--locked"));
                let package = command.cwd.as_ref().unwrap().join("../target/package");
                std::fs::create_dir_all(&package)?;
                std::fs::write(
                    package.join("weather-1.2.0.crate"),
                    archive("weather-1.2.0"),
                )?;
                return Ok(CommandOutput {
                    success: true,
                    ..Default::default()
                });
            }
            assert_eq!(
                &command.args[..5],
                [
                    "publish",
                    "--no-verify",
                    "--allow-dirty",
                    "--registry",
                    "company"
                ]
            );
            assert!(command.args.iter().any(|value| value == "--locked"));
            assert_eq!(
                command.env,
                [("CARGO_REGISTRIES_COMPANY_TOKEN".into(), "explicit".into())]
            );
            assert_eq!(
                std::fs::read_to_string(command.cwd.as_ref().unwrap().join("Cargo.lock"))?,
                "version = 4\n"
            );
            Ok(CommandOutput {
                success: true,
                ..Default::default()
            })
        }
    }

    fn response(
        url: &'static str,
        auth: Option<&'static str>,
        status: u16,
        body: impl Into<Vec<u8>>,
    ) -> (&'static str, Option<&'static str>, HttpResponse) {
        (
            url,
            auth,
            HttpResponse {
                status,
                location: None,
                body: body.into(),
            },
        )
    }

    fn channel(responses: Vec<(&'static str, Option<&'static str>, HttpResponse)>) -> CargoChannel {
        CargoChannel::with_transport(
            &config(),
            Box::new(Http {
                responses: RefCell::new(responses.into()),
                revoked: RefCell::default(),
            }),
            Box::new(Runner),
            Some("explicit".into()),
        )
        .unwrap()
    }

    fn archive(root: &str) -> Vec<u8> {
        let mut archive = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::default()));
        for (name, data) in [
            (
                "crucible.json",
                r#"{"schemaVersion":2,"contentDigest":"sdk:sha256:1234","generatorChanges":31}"#,
            ),
            ("crucible-model.json", "{}"),
            ("Cargo.lock", "version = 4\n"),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_mode(0o644);
            header.set_size(data.len() as u64);
            archive
                .append_data(&mut header, format!("{root}/{name}"), data.as_bytes())
                .unwrap();
        }
        archive.into_inner().unwrap().finish().unwrap()
    }

    const ENTRY: &str = "https://registry.example/index/we/at/weather";
    const CONFIG: &str = "https://registry.example/index/config.json";
    const INDEX_CONFIG: &str = r#"{"dl":"https://download.example/{crate}/{version}.crate","api":"https://registry.example"}"#;

    fn entry(version: &str, checksum: &str, yanked: bool) -> String {
        serde_json::json!({"name": "weather", "vers": version, "cksum": checksum, "yanked": yanked})
            .to_string()
    }

    #[test]
    fn sparse_baselines_are_read_from_the_checksummed_archive() {
        assert_eq!(
            [prefix("a"), prefix("ab"), prefix("abc"), prefix("weather")],
            ["1", "2", "3/a", "we/at"]
        );
        assert!(
            channel(vec![response(ENTRY, Some("explicit"), 404, "")])
                .latest()
                .unwrap()
                .is_none()
        );
        let bytes = archive("weather-1.2.0");
        let checksum = sha256_bytes(&bytes);
        let index = [
            entry("1.2.0", &checksum, true),
            entry("1.1.0", &checksum, false),
            entry("2.0.0-rc.1", &checksum, false),
        ]
        .join("\n");
        let channel = channel(vec![
            response(ENTRY, Some("explicit"), 200, index),
            response(CONFIG, Some("explicit"), 200, INDEX_CONFIG),
            response(
                "https://download.example/weather/1.2.0.crate",
                None,
                200,
                bytes.clone(),
            ),
        ]);
        let last = channel.read_last().unwrap();
        let last = last.last().unwrap();
        assert_eq!(last.version.to_string(), "1.2.0");
        assert_eq!(last.content_digest(), Some("sdk:sha256:1234"));
        assert_eq!(last.model.as_deref(), Some("{}"));
        let provenance = last.provenance.as_ref().unwrap();
        assert_eq!(provenance.generator_changes, Some(31));
        assert_eq!(provenance.source, None);
        let error = verify_crate(&bytes, "other", "1.2.0").unwrap_err();
        assert!(
            error.contains("top directory is weather-1.2.0, expected other-1.2.0"),
            "{error}"
        );
    }

    #[test]
    fn token_auth_and_post_publish_checksum_use_the_tested_crate() {
        let root = tempfile::tempdir().unwrap();
        let input = root.path().join("input");
        std::fs::create_dir(&input).unwrap();
        std::fs::write(input.join("Cargo.toml"), "").unwrap();
        write_tree_archive(&input, &root.path().join("package.tar")).unwrap();
        let bytes = archive("weather-1.2.0");
        let artifact = root.path().join("weather-1.2.0.crate");
        std::fs::write(&artifact, &bytes).unwrap();
        let version = "1.2.0".parse().unwrap();
        let checksum = sha256_bytes(&bytes);
        let request = PublishRequest {
            sdk: "rust",
            version: &version,
            artifact: &artifact,
            source_commit: None,
            package: Some("weather"),
        };
        for (remote, good) in [(checksum.as_str(), true), ("00".repeat(32).as_str(), false)] {
            let channel = channel(vec![
                response(CONFIG, Some("explicit"), 200, INDEX_CONFIG),
                response(ENTRY, Some("explicit"), 200, entry("1.2.0", remote, false)),
                response(ENTRY, Some("explicit"), 200, entry("1.2.0", remote, false)),
            ]);
            assert!(
                channel.describe_publish(&request).unwrap()[2]
                    .contains("cargo publish --no-verify")
            );
            assert_eq!(channel.publish(&request).is_ok(), good);
            assert_eq!(
                channel.check_published(&version, &artifact).unwrap() == Published::SameBytes,
                good
            );
        }
    }

    #[test]
    fn alternative_registry_requires_a_private_https_index_and_publish_api() {
        let version = "1.2.0".parse().unwrap();
        let request = PublishRequest {
            sdk: "rust",
            version: &version,
            artifact: std::path::Path::new("not-staged.crate"),
            source_commit: None,
            package: Some("weather"),
        };
        for api in [
            None,
            Some("http://registry.example"),
            Some("https://crates.io"),
            Some("https://www.crates.io."),
        ] {
            let config = serde_json::json!({"dl": "https://registry.example/download", "api": api})
                .to_string();
            let error = channel(vec![response(CONFIG, Some("explicit"), 200, config)])
                .publish(&request)
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("alternative HTTPS publishing API"),
                "{error}"
            );
        }
        for index in [
            None,
            Some("http://registry.example"),
            Some("https://index.crates.io."),
        ] {
            let config = CargoChannelConfig {
                index: index.map(str::to_owned),
                ..config()
            };
            assert!(
                CargoChannel::with_transport(
                    &config,
                    Box::new(Http {
                        responses: RefCell::default(),
                        revoked: RefCell::default()
                    }),
                    Box::new(Runner),
                    None,
                )
                .is_err()
            );
        }
    }

    #[test]
    fn bytes_that_cannot_be_repackaged_fail_before_the_upload() {
        let root = tempfile::tempdir().unwrap();
        let input = root.path().join("input");
        std::fs::create_dir(&input).unwrap();
        std::fs::write(input.join("Cargo.toml"), "").unwrap();
        write_tree_archive(&input, &root.path().join("package.tar")).unwrap();
        let mut bytes = archive("weather-1.2.0");
        bytes[4] = 42; // Change gzip's modification time without changing the tar.
        let artifact = root.path().join("weather-1.2.0.crate");
        std::fs::write(&artifact, bytes).unwrap();
        let version = "1.2.0".parse().unwrap();
        let error = channel(vec![response(CONFIG, Some("explicit"), 200, INDEX_CONFIG)])
            .publish(&PublishRequest {
                sdk: "rust",
                version: &version,
                artifact: &artifact,
                source_commit: None,
                package: Some("weather"),
            })
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("repackaged crate does not match the tested checksum"),
            "{error}"
        );
    }

    #[test]
    fn crates_io_trusted_publishing_uses_the_registry_audience_and_jwt_exchange() {
        let channel = CargoChannel::with_transport(
            &CargoChannelConfig {
                registry: "crates-io".into(),
                package: "weather".into(),
                index: None,
            },
            Box::new(Http {
                responses: RefCell::default(),
                revoked: RefCell::default(),
            }),
            Box::new(Runner),
            None,
        )
        .unwrap();
        assert_eq!(
            channel
                .trusted_token("https://actions.example/identity?job=test", "actions-token")
                .unwrap(),
            "short-lived"
        );
        assert!(
            channel
                .trusted_token("http://actions.example/identity", "actions-token")
                .is_err()
        );
    }
    #[test]
    fn minted_tokens_are_revoked_after_a_failed_cargo_command() {
        struct FailingCargo;
        impl CommandRunner for FailingCargo {
            fn run(&self, command: &CommandLine) -> io::Result<CommandOutput> {
                assert_eq!(
                    command.env,
                    [("CARGO_REGISTRY_TOKEN".into(), "short-lived".into())]
                );
                assert!(!format!("{command:?}").contains("short-lived"));
                Ok(CommandOutput {
                    stderr: b"bad token short-lived".to_vec(),
                    ..Default::default()
                })
            }
        }

        let http = std::rc::Rc::new(Http {
            responses: RefCell::default(),
            revoked: RefCell::default(),
        });
        let channel = CargoChannel::with_transport(
            &CargoChannelConfig {
                registry: "crates-io".into(),
                package: "weather".into(),
                index: None,
            },
            Box::new(http.clone()),
            Box::new(FailingCargo),
            None,
        )
        .unwrap();
        let error = channel
            .upload(std::path::Path::new("."), |name| match name {
                "ACTIONS_ID_TOKEN_REQUEST_URL" => {
                    Some("https://actions.example/identity?job=test".into())
                }
                "ACTIONS_ID_TOKEN_REQUEST_TOKEN" => Some("actions-token".into()),
                _ => None,
            })
            .unwrap_err()
            .to_string();
        assert!(error.contains("bad token <redacted>"), "{error}");
        assert_eq!(*http.revoked.borrow(), ["short-lived"]);
    }
}
