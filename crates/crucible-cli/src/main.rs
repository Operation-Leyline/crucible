use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand, ValueEnum};
use crucible_ir::ShapeId;
use crucible_ir::ir::Service;

mod export_artifact;
mod generate;
mod output;
mod policy;
mod scaffold;
mod sdk;
mod starter;
mod summary;
mod upgrade_guide;

use generate::generate;
use summary::summary;

/// Generate servers, clients, and infrastructure packages from a Crucible model.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Args)]
struct Source {
    /// A Crucible language package (a directory whose crucible.toml has [model]).
    model: PathBuf,
    /// The service to lower, when the model defines several.
    #[arg(long)]
    service: Option<ShapeId>,
    /// Generate for this supported release, from the current model as it
    /// sees it (an SDK line): its types, its operations and the release
    /// its clients send. Defaults to the current release. A server is
    /// never generated for one: it serves every release.
    #[arg(long, value_name = "RELEASE")]
    api_version: Option<String>,
}

#[derive(Subcommand)]
enum Command {
    /// Export a named artifact from a Cargo model package.
    ExportArtifact(export_artifact::Args),
    /// Create a single-crate Hello service or Rust client with Crucible generation.
    New {
        /// Cargo package name, for example hello-service.
        name: String,
        /// Create a Rust client library with a runnable Hello example.
        #[arg(long)]
        client: bool,
        /// Destination directory; defaults to the package name. Must be empty.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Override this CLI's matching Crucible source revision.
        #[arg(long, conflicts_with = "runtime_path")]
        crucible_rev: Option<String>,
        /// Use a local Crucible checkout for development and qualification.
        #[arg(long)]
        runtime_path: Option<PathBuf>,
    },
    /// Load a model and report every construct crucible cannot generate from.
    Check {
        #[command(flatten)]
        source: Source,
        /// Check the capabilities of a particular generated client. Without
        /// it, every capability some generator supports is accepted.
        #[arg(long, value_enum)]
        target: Option<ClientLanguage>,
        /// Run project policy rules in addition to the supported-subset check.
        #[arg(long)]
        config: Option<PathBuf>,
    },
    /// Compare an old contract with a proposed one, reporting compatibility findings.
    Diff {
        /// Baseline package directory (holding crucible.toml with [model]).
        old: PathBuf,
        /// Proposed package directory.
        new: PathBuf,
        #[arg(long)]
        service: Option<ShapeId>,
        #[arg(long)]
        config: Option<PathBuf>,
        /// Print a machine-readable report, including excepted findings.
        #[arg(long)]
        json: bool,
    },
    /// Print the tested extended capabilities of each client as JSON.
    Capabilities,
    /// Generate code for one target.
    Generate {
        /// Public outputs omit @internal API unless explicitly selected.
        #[arg(long, global = true, value_enum, default_value = "external")]
        audience: AudienceArg,
        #[command(subcommand)]
        target: Box<Target>,
    },
    /// Freeze a `.cru` package's release as a snapshot of its compiled
    /// model, `releases/<version>.json`, recorded in `releases/crucible.lock`.
    /// `[model.baseline]` points at the latest; every later build fails on a
    /// breaking change against it.
    Freeze {
        /// The package directory, holding crucible.toml with [model].
        package: PathBuf,
        /// The releases directory. Defaults to `releases` inside the package.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Freeze the package as it was at this git commit or tag, to backfill
        /// a release that was never frozen. Compiled with this compiler.
        #[arg(long, value_name = "GIT_REF")]
        from: Option<String>,
    },
    /// Compile a `.cru` package and print the lowered model, with its custom
    /// metadata and documentation, for tools that read the contract (policy
    /// scripts, build steps) without linking the compiler.
    Compile {
        /// The package directory, holding crucible.toml with [model].
        package: PathBuf,
        /// The service to lower, when the package declares several.
        #[arg(long)]
        service: Option<ShapeId>,
        /// Print the model as JSON: the release snapshot format, in full.
        #[arg(long, required = true)]
        json: bool,
        /// Write the JSON to this file instead of standard output.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Work with the SDKs a service declares in crucible-sdk.toml.
    Sdk(sdk::SdkArgs),
    /// Write a stub for every operation that has no file yet: one file per
    /// operation, in a folder per resource (`service/` for the operations the
    /// service binds), under `--out`. Existing files are never overwritten.
    Scaffold {
        #[command(flatten)]
        source: Source,
        /// The operations folder.
        #[arg(long, default_value = "src/operations")]
        out: PathBuf,
        /// Override the derived service namespace (default: crate::<service_name>).
        #[arg(long)]
        contract: Option<String>,
        /// The type that implements every operation.
        #[arg(long, default_value = "crate::operations::Service")]
        service_type: String,
    },
    /// Write the upgrade guide between two supported releases of a `.cru`
    /// package as Markdown: each migration between them, oldest first, with
    /// its documentation, every change in model terms and what a client of
    /// the release before it sees instead, the operations it retired, the
    /// sunsets on the way, and what was added since.
    UpgradeGuide(upgrade_guide::Args),
}

#[derive(Clone, Copy, ValueEnum)]
enum AudienceArg {
    External,
    Internal,
}

impl From<AudienceArg> for crucible_codegen::Audience {
    fn from(value: AudienceArg) -> Self {
        match value {
            AudienceArg::External => Self::External,
            AudienceArg::Internal => Self::Internal,
        }
    }
}

/// Where describe.json carries the operations' JSON Schemas.
#[derive(Clone, Copy, ValueEnum)]
enum SchemasArg {
    /// Each schema self-contained, with its own `$defs`.
    Inline,
    /// One root `schemas` map; each operation's schema a `$ref` into it.
    Shared,
    /// No operation schemas.
    Omit,
}

impl From<SchemasArg> for crucible_codegen_docs::Schemas {
    fn from(value: SchemasArg) -> Self {
        match value {
            SchemasArg::Inline => Self::Inline,
            SchemasArg::Shared => Self::Shared,
            SchemasArg::Omit => Self::Omit,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum ClientLanguage {
    Rust,
    Ts,
    Python,
    Go,
    Java,
    Kotlin,
    Csharp,
    Swift,
    Dart,
    Php,
    Ruby,
    Cpp,
    C,
    R,
}

impl ClientLanguage {
    const ALL: [Self; 14] = [
        Self::Rust,
        Self::Ts,
        Self::Python,
        Self::Go,
        Self::Java,
        Self::Kotlin,
        Self::Csharp,
        Self::Swift,
        Self::Dart,
        Self::Php,
        Self::Ruby,
        Self::Cpp,
        Self::C,
        Self::R,
    ];

    fn capabilities(self) -> crucible_ir::Capabilities {
        match self {
            Self::Rust => crucible_codegen_rust::client_capabilities(),
            Self::Ts => crucible_codegen_ts::capabilities(),
            Self::Python => crucible_codegen_python::capabilities(),
            Self::Go => crucible_codegen_go::capabilities(),
            Self::Java => crucible_codegen_java::capabilities(),
            Self::Kotlin => crucible_codegen_kotlin::capabilities(),
            Self::Csharp => crucible_codegen_csharp::capabilities(),
            Self::Swift => crucible_codegen_swift::capabilities(),
            Self::Dart => crucible_codegen_dart::capabilities(),
            Self::Php => crucible_codegen_php::capabilities(),
            Self::Ruby => crucible_codegen_ruby::capabilities(),
            Self::Cpp => crucible_codegen_cpp::capabilities(),
            Self::C => crucible_codegen_c::capabilities(),
            Self::R => crucible_codegen_r::capabilities(),
        }
    }
}

#[derive(Subcommand)]
enum Target {
    /// A Markdown API reference in mdBook layout, with describe.json.
    Docs {
        #[command(flatten)]
        source: Source,
        /// Output directory; only previously generated files are replaced.
        #[arg(long)]
        out: PathBuf,
        /// A crucible-sdk.toml whose SDKs sdks.json (crucible.sdks/1)
        /// describes beside describe.json: those the audience may see.
        #[arg(long, value_name = "FILE")]
        sdks: Option<PathBuf>,
        /// The released version of an SDK of --sdks, as NAME=VERSION
        /// (ts=1.4.0), repeated for each: its guide in sdks.json installs
        /// that version from its release channel. Without one an SDK is
        /// described as a development package.
        #[arg(long = "sdk-version", value_name = "NAME=VERSION", requires = "sdks")]
        sdk_versions: Vec<String>,
        /// Also write openapi.json beside describe.json: the same API as
        /// an OpenAPI 3.1 document (`crucible generate openapi`), for a
        /// site to offer as a download.
        #[arg(long)]
        openapi: bool,
        /// The API server URL openapi.json names, including any deployment
        /// path prefix; relative paths without it.
        #[arg(long, requires = "openapi")]
        endpoint: Option<String>,
        /// Where describe.json carries each operation's inputSchema and
        /// outputSchema; every mode is crucible.describe/1.
        #[arg(long, value_enum, default_value = "inline")]
        schemas: SchemasArg,
        /// Document every supported release: each release's reference in
        /// a directory named for it, with an index.html and an llms.txt
        /// that list them, so a site can serve them side by side. Leave
        /// out --api-version, which selects one release.
        #[arg(long)]
        all_releases: bool,
    },
    /// A standalone JSON Schema Draft 2020-12 document for a named shape.
    JsonSchema {
        #[command(flatten)]
        source: Source,
        /// Fully qualified shape id or unambiguous shape name.
        #[arg(long)]
        shape: String,
        /// The JSON file to write.
        #[arg(long)]
        out: PathBuf,
    },
    /// An OpenAPI 3.1 JSON document for a REST JSON service.
    Openapi {
        #[command(flatten)]
        source: Source,
        /// The JSON file to write.
        #[arg(long)]
        out: PathBuf,
        /// The API server URL, including any deployment path prefix.
        #[arg(long)]
        endpoint: Option<String>,
    },
    /// A jsii-compatible CDK construct library for explicitly selected resources.
    Cdk {
        #[command(flatten)]
        source: Source,
        /// Provisioning bindings, including the existing provider contract.
        #[arg(long)]
        bindings: PathBuf,
        /// Package metadata and jsii language target configuration.
        #[arg(long)]
        config: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// A Terraform/OpenTofu provider for explicitly bound resource lifecycles.
    Terraform {
        #[command(flatten)]
        source: Source,
        #[arg(long)]
        bindings: PathBuf,
        #[arg(long)]
        module_path: String,
        #[arg(long)]
        provider_name: String,
        #[arg(long)]
        provider_address: String,
        #[arg(long)]
        out: PathBuf,
    },
    /// A standalone Rust service CLI backed by the generated Rust client.
    Cli {
        #[command(flatten)]
        source: Source,
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        bin_name: String,
        #[arg(long, default_value = "0.0.0")]
        package_version: String,
        #[arg(long)]
        endpoint: Option<String>,
        /// Crucible checkout supplying the unpublished client and CLI runtimes.
        #[arg(long)]
        runtime_path: PathBuf,
    },
    /// A Ruby gem with native models and lazy pagination.
    Ruby {
        #[command(flatten)]
        source: Source,
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        package_name: String,
        #[arg(long)]
        module_name: String,
        #[arg(long, default_value = "0.0.0")]
        package_version: String,
        #[arg(long)]
        endpoint: Option<String>,
    },
    /// A native C17 CMake package with arena-owned models and libcurl transport.
    C {
        #[command(flatten)]
        source: Source,
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        package_name: String,
        #[arg(long)]
        prefix: String,
        #[arg(long, default_value = "0.0.0")]
        package_version: String,
        #[arg(long)]
        endpoint: Option<String>,
    },
    /// An R package with S3 models and lazy page iteration.
    R {
        #[command(flatten)]
        source: Source,
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        package_name: String,
        #[arg(long, default_value = "0.0.0")]
        package_version: String,
        #[arg(long)]
        endpoint: Option<String>,
    },
    /// A C++20 CMake package with native models and libcurl transport.
    Cpp {
        #[command(flatten)]
        source: Source,
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        package_name: String,
        #[arg(long)]
        namespace: String,
        #[arg(long, default_value = "0.0.0")]
        package_version: String,
        #[arg(long)]
        endpoint: Option<String>,
    },
    /// A PHP Composer package with typed operations and lazy pagination.
    Php {
        #[command(flatten)]
        source: Source,
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        package_name: String,
        #[arg(long)]
        namespace: String,
        #[arg(long, default_value = "0.0.0")]
        package_version: String,
        #[arg(long)]
        endpoint: Option<String>,
    },
    /// A Dart package with Future operations and Stream pagination.
    Dart {
        #[command(flatten)]
        source: Source,
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        package_name: String,
        #[arg(long, default_value = "0.0.0-dev")]
        package_version: String,
        #[arg(long)]
        endpoint: Option<String>,
    },
    /// A Swift package with native async operations and AsyncSequence pagination.
    Swift {
        #[command(flatten)]
        source: Source,
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        package_name: String,
        #[arg(long)]
        module_name: String,
        #[arg(long, default_value = "0.0.0-dev")]
        package_version: String,
        #[arg(long)]
        endpoint: Option<String>,
    },
    /// A .NET 8 NuGet package with synchronous and asynchronous clients.
    Csharp {
        #[command(flatten)]
        source: Source,
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        namespace: String,
        #[arg(long)]
        package_id: String,
        #[arg(long, default_value = "0.0.0-dev")]
        package_version: String,
        #[arg(long)]
        endpoint: Option<String>,
    },
    /// A Kotlin Multiplatform package with suspend operations and Flow pagination.
    Kotlin {
        #[command(flatten)]
        source: Source,
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        group_id: String,
        #[arg(long)]
        artifact_id: String,
        #[arg(long)]
        package_name: String,
        #[arg(long, default_value = "0.0.0-SNAPSHOT")]
        package_version: String,
        #[arg(long)]
        endpoint: Option<String>,
    },
    /// A Java client package.
    Java {
        #[command(flatten)]
        source: Source,
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        group_id: String,
        #[arg(long)]
        artifact_id: String,
        #[arg(long)]
        package_name: String,
        #[arg(long, default_value = "0.0.0-SNAPSHOT")]
        package_version: String,
        #[arg(long)]
        endpoint: Option<String>,
    },
    /// A Go module with typed models and context-aware HTTP clients.
    Go {
        #[command(flatten)]
        source: Source,
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        module_path: String,
        #[arg(long)]
        package_name: String,
        #[arg(long)]
        endpoint: Option<String>,
    },
    /// A typed Python package with synchronous and asynchronous clients.
    Python {
        #[command(flatten)]
        source: Source,
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        package_name: String,
        #[arg(long)]
        module_name: String,
        #[arg(long, default_value = "0.0.0.dev0")]
        package_version: String,
        #[arg(long)]
        endpoint: Option<String>,
    },
    /// A fetch-based TypeScript client package.
    Ts {
        #[command(flatten)]
        source: Source,
        /// SDK output directory. Only previously generated files are replaced.
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        package_name: String,
        #[arg(long, default_value = "0.0.0-dev")]
        package_version: String,
        /// The client class name; defaults to the service name plus `Client`.
        #[arg(long)]
        client_name: Option<String>,
        /// The endpoint a client uses when its config names none.
        #[arg(long)]
        endpoint: Option<String>,
        /// Middleware every client runs by default.
        #[arg(long, value_enum)]
        middleware: Vec<MiddlewareArg>,
        /// A JSON file merged over the generated package.json. It cannot set
        /// the name, version, crucible, files, private or publishConfig.
        #[arg(long)]
        package_json: Option<PathBuf>,
        #[command(flatten)]
        metadata: MetadataArgs,
        /// The npm registry to publish to: package.json `publishConfig.registry`.
        #[arg(long)]
        npm_registry: Option<String>,
        /// `publishConfig.access`: public or restricted.
        #[arg(long, requires = "npm_registry", value_parser = ["public", "restricted"])]
        npm_access: Option<String>,
    },
    /// Rust server bindings as one file, or a complete Cargo SDK with --client.
    Rust {
        #[command(flatten)]
        source: Source,
        /// Server output file, or client Cargo package directory.
        #[arg(long)]
        out: PathBuf,
        /// The client instead of the server side.
        #[arg(long)]
        client: bool,
        /// Cargo SDK package name; defaults to the service name followed by -sdk.
        #[arg(long, requires = "client")]
        package_name: Option<String>,
        /// Cargo SDK package version; defaults to the generator version.
        #[arg(long, requires = "client")]
        package_version: Option<String>,
        /// Local Rust client runtime crate for development.
        #[arg(long, requires = "client")]
        runtime_path: Option<PathBuf>,
        /// The error a rejected request becomes; defaults to the service's
        /// one error named *Validation*.
        #[arg(long)]
        validation_error: Option<ShapeId>,
        /// The error internal failures are answered with; defaults to the
        /// service's one server error with status 500.
        #[arg(long)]
        internal_error: Option<ShapeId>,
        /// The modelled HTTP 404 error for an unmatched route; defaults to
        /// crucible.errors#UnknownOperationException when declared.
        #[arg(long)]
        unknown_operation_error: Option<ShapeId>,
        /// Every structure an input reaches refuses unknown members.
        #[arg(long)]
        strict_inputs: bool,
        #[command(flatten)]
        metadata: MetadataArgs,
    },
}

/// The common package metadata keys, for an ad hoc package
/// (docs/sdk-packaging.md, "The common keys").
#[derive(Args)]
struct MetadataArgs {
    /// One paragraph describing the package; defaults to a generated one.
    #[arg(long)]
    description: Option<String>,
    /// The source repository's URL.
    #[arg(long)]
    repository: Option<String>,
    /// The project's home page URL.
    #[arg(long)]
    homepage: Option<String>,
    /// The documentation URL, where the ecosystem has a field for it.
    #[arg(long)]
    documentation: Option<String>,
    /// An SPDX license expression.
    #[arg(long, conflicts_with = "license_file")]
    license: Option<String>,
    /// A license file, copied into the package as LICENSE.
    #[arg(long)]
    license_file: Option<PathBuf>,
    /// `Name <email>`; repeat for more. The first is the maintainer.
    #[arg(long = "author", value_name = "AUTHOR")]
    authors: Vec<String>,
    /// A Markdown file, copied into the package as README.md in place of
    /// the generated one.
    #[arg(long)]
    readme: Option<PathBuf>,
    /// A Markdown file, copied into the package as AGENTS.md in place of
    /// the generated one.
    #[arg(long)]
    agents: Option<PathBuf>,
    /// A registry keyword; repeat for more.
    #[arg(long = "keyword", value_name = "KEYWORD")]
    keywords: Vec<String>,
    /// Never publish to a public registry: the manifest carries the guard.
    #[arg(long)]
    private: bool,
}

impl MetadataArgs {
    fn is_empty(&self) -> bool {
        self.description.is_none()
            && self.repository.is_none()
            && self.homepage.is_none()
            && self.documentation.is_none()
            && self.license.is_none()
            && self.license_file.is_none()
            && self.authors.is_empty()
            && self.readme.is_none()
            && self.agents.is_none()
            && self.keywords.is_empty()
            && !self.private
    }

    /// The metadata, with the README and license read as LF text.
    fn read(self) -> Result<crucible_codegen::PackageMetadata, String> {
        let read = |path: Option<PathBuf>| {
            path.map(|path| {
                std::fs::read_to_string(&path)
                    .map(|text| crucible_codegen::metadata::normalize_text(&text))
                    .map_err(|error| format!("cannot read {}: {error}", path.display()))
            })
            .transpose()
        };
        let mut metadata = crucible_codegen::PackageMetadata::new();
        metadata.description = self.description;
        metadata.repository = self.repository;
        metadata.homepage = self.homepage;
        metadata.documentation = self.documentation;
        metadata.license = self.license;
        metadata.license_file = read(self.license_file)?;
        metadata.authors = self.authors;
        metadata.readme = read(self.readme)?;
        metadata.agents = read(self.agents)?;
        metadata.keywords = self.keywords;
        metadata.private = self.private;
        Ok(metadata)
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum MiddlewareArg {
    /// `x-amz-content-sha256` on every POST, PUT and PATCH and on any
    /// other request with a body.
    ContentSha256,
}

fn main() -> ExitCode {
    use clap::{CommandFactory, FromArgMatches};
    // The version names the revision too: it is what `crucible sdk`'s
    // revision check compares with a service's Cargo.lock.
    let version: &'static str = Box::leak(version().into_boxed_str());
    let matches = Cli::command().version(version).get_matches();
    match Cli::from_arg_matches(&matches) {
        Ok(cli) => run(cli.command),
        Err(error) => error.exit(),
    }
}

/// `X.Y.Z (<revision>)`, `X.Y.Z (<revision>+dirty)` from a checkout with
/// uncommitted changes, or `X.Y.Z` without a verified Git revision.
fn version() -> String {
    match crucible_revision::recorded_revision() {
        Some(revision) => format!("{} ({revision})", env!("CARGO_PKG_VERSION")),
        None => env!("CARGO_PKG_VERSION").into(),
    }
}

// Keep parsing separate from dispatch: their debug-build stack frames together
// can exceed Windows' main-thread stack as the CLI's target portfolio grows.
fn run(command: Command) -> ExitCode {
    let result = match command {
        Command::ExportArtifact(args) => export_artifact::run(&args),
        Command::New {
            name,
            client,
            out,
            crucible_rev,
            runtime_path,
        } => {
            let out = out.unwrap_or_else(|| PathBuf::from(&name));
            starter::create(&name, &out, crucible_rev.as_deref(), runtime_path.as_deref(), client)
                .map(|()| {
                    if client {
                        println!("Created {}. Build with: cd {} && cargo build; call a Hello service with: cargo run --example hello -- <endpoint>", name, out.display());
                    } else {
                        println!("Created {}. Open {} in RustRover and Run, or: cd {} && cargo run", name, out.display(), out.display());
                    }
                })
        }
        Command::Check {
            source,
            target,
            config,
        } => lower_cru(&source, true).and_then(|full| {
            // A package's manifest may carry its policy; --config selects
            // another. Policy reads the model as written, not a release's
            // view of it.
            let manifest = is_cru_package(&source.model)
                .then(|| source.model.join("crucible.toml"))
                .filter(|path| {
                    std::fs::read_to_string(path)
                        .is_ok_and(|text| crucible_policy::Config::declares_policy(&text))
                });
            let service = select(full.clone(), &source)?;
            // An empty set would refuse every gated feature (`sparse`, ...)
            // that the model is allowed to use; only a named client narrows it.
            service
                .require_capabilities(&target.map(ClientLanguage::capabilities).unwrap_or_else(
                    || crucible_ir::Capabilities::new(crucible_ir::Feature::ALL.iter().copied()),
                ))
                .map_err(|d| d.to_string())?;
            if let Some(path) = config.or(manifest) {
                policy::check(&full, &path)?;
            }
            print!("{}", summary(&service));
            Ok(())
        }),
        Command::Diff {
            old,
            new,
            service,
            config,
            json,
        } => policy::diff(&old, &new, service.as_ref(), config.as_deref(), json),
        Command::Capabilities => {
            let capabilities: BTreeMap<_, _> = ClientLanguage::ALL
                .into_iter()
                .map(|target| {
                    (
                        target
                            .to_possible_value()
                            .expect("every language has a CLI name")
                            .get_name()
                            .to_owned(),
                        target
                            .capabilities()
                            .iter()
                            .map(|feature| feature.name())
                            .collect::<Vec<_>>(),
                    )
                })
                .collect();
            println!(
                "{}",
                serde_json::to_string_pretty(&capabilities).expect("capabilities are JSON strings")
            );
            Ok(())
        }
        Command::Generate { target, audience } => generate(*target, audience.into()),
        Command::Freeze { package, out, from } => freeze(&package, out.as_deref(), from.as_deref()),
        Command::Compile {
            package,
            service,
            json: _,
            out,
        } => compile(package, service, out.as_deref()),
        Command::Sdk(args) => sdk::run(args),
        Command::Scaffold {
            source,
            out,
            contract,
            service_type,
        } => lower(&source).and_then(|service| {
            if crucible_ir::versions::is_line(&service) {
                return Err(format!(
                    "--api-version {}: scaffolding writes a server's operations, and a server serves every release from the current model; scaffold without --api-version",
                    service.version
                ));
            }
            let options = crucible_codegen_rust::ScaffoldOptions {
                contract,
                service_type,
            };
            scaffold::run(&service, &out, &options)
        }),
        Command::UpgradeGuide(args) => upgrade_guide::run(args),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn lower(source: &Source) -> Result<Service, String> {
    lower_with_capabilities(source, &crucible_ir::Capabilities::default())
}

fn lower_with_capabilities(
    source: &Source,
    capabilities: &crucible_ir::Capabilities,
) -> Result<Service, String> {
    let service = select(lower_cru(source, true)?, source)?;
    service
        .require_capabilities(capabilities)
        .map_err(|d| d.to_string())?;
    Ok(service)
}

fn lower_for_audience(
    source: &Source,
    audience: crucible_codegen::Audience,
    capabilities: &crucible_ir::Capabilities,
) -> Result<Service, String> {
    let all = crucible_ir::Capabilities::new(crucible_ir::Feature::ALL.iter().copied());
    let full = lower_with_capabilities(source, &all)?;
    let projected = crucible_ir::project(&full, audience).map_err(|d| d.to_string())?;
    projected
        .require_capabilities(capabilities)
        .map_err(|d| d.to_string())?;
    Ok(projected)
}

/// [`lower_for_audience`] for a client: the capabilities are checked on
/// what the client generates, without the sender-signed operations it
/// leaves out (decision 81), so a construct only they use does not block
/// it. The projection itself is returned: the client takes its view.
fn lower_for_client(
    source: &Source,
    audience: crucible_codegen::Audience,
    capabilities: &crucible_ir::Capabilities,
) -> Result<Service, String> {
    let all = crucible_ir::Capabilities::new(crucible_ir::Feature::ALL.iter().copied());
    let full = lower_with_capabilities(source, &all)?;
    let projected = crucible_ir::project(&full, audience).map_err(|d| d.to_string())?;
    crucible_ir::client_view(&projected)
        .require_capabilities(capabilities)
        .map_err(|d| d.to_string())?;
    Ok(projected)
}

/// `service`, the current model as lowered with its versions, as the
/// release `--api-version` names sees it (an SDK line, decision 76), the
/// one function a build calls too; the current model without the flag. A
/// release outside the chain is an error naming the supported ones.
fn select(service: Service, source: &Source) -> Result<Service, String> {
    match &source.api_version {
        None => Ok(service),
        Some(release) => crucible_ir::versions::line(&service, release)
            .map_err(|diagnostics| format!("--api-version {release}: {diagnostics}")),
    }
}

/// Whether `path` is a Crucible language package.
fn is_cru_package(path: &Path) -> bool {
    path.is_dir() && crucible_lang::is_package(path)
}

/// Compiles a language package straight to the IR, as `crucible-build` does.
/// `guarded` also runs the compatibility guard against the package's baseline,
/// which a build and `check` want and an explicit `diff` does not.
fn lower_cru(source: &Source, guarded: bool) -> Result<Service, String> {
    let path = &source.model;
    if !is_cru_package(path) {
        return Err(format!(
            "{} is not a Crucible language package (a directory whose crucible.toml has [model])",
            path.display()
        ));
    }
    let package = crucible_lang::load_package(path)?;
    if let Some(id) = &source.service
        && id.namespace() != package.namespace
    {
        return Err(format!(
            "{}: the package namespace is {}, so it has no service {id}",
            path.display(),
            package.namespace
        ));
    }
    let name = source.service.as_ref().map(ShapeId::name);
    let compiled = crucible_lang::compile(&package, name);
    let rendered = compiled.render();
    let Some(service) = compiled.service.clone() else {
        return Err(format!("{} does not compile:\n{rendered}", path.display()));
    };
    // Warnings and advice do not stop generation; show them all the same.
    for line in rendered
        .lines()
        .filter(|line| line.contains(": warning: ") || line.contains(": advice: "))
    {
        eprintln!("{line}");
    }
    // The compatibility guard: a breaking change against the package's
    // frozen baseline that no migration declares fails, as it does in a build.
    if !guarded {
        return Ok(service);
    }
    let manifest = path.join("crucible.toml");
    let config = std::fs::read_to_string(&manifest)
        .ok()
        .filter(|text| crucible_policy::Config::declares_policy(text))
        .map(|_| crucible_policy::Config::load(&manifest))
        .transpose()?
        .unwrap_or_default();
    // The frozen releases, read once for the guard and the versions.
    // The older releases the service still serves, as a build lowers them,
    // each projected and checked: the reference documents them, and a
    // server generated here serves them. Every problem the guard and the
    // versions find is listed before the command fails.
    let releases = crucible_lang::Releases::default();
    let own = package.files.len();
    let checked = crucible_lang::check_in(&package, &compiled, own, &config, &releases);
    if let Some(failure) = checked.failure(path, &compiled) {
        return Err(failure);
    }
    eprint!("{}", checked.render(&compiled));
    let mut service = service;
    service.versions = checked.versions.versions;
    Ok(service)
}

/// `crucible compile --json`: the package's lowered model as the release
/// snapshot format, documentation and custom metadata included.
fn compile(package: PathBuf, service: Option<ShapeId>, out: Option<&Path>) -> Result<(), String> {
    let service = lower_cru(
        &Source {
            model: package,
            service,
            api_version: None,
        },
        true,
    )?;
    let compiler = format!("crucible {}", env!("CARGO_PKG_VERSION"));
    let text = crucible_ir::snapshot::write(&service, &compiler);
    match out {
        Some(path) => {
            // `--out target/model.json` works on a checkout with no `target`.
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                std::fs::create_dir_all(parent)
                    .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
            }
            std::fs::write(path, text)
                .map_err(|error| format!("cannot write {}: {error}", path.display()))
        }
        None => {
            print!("{text}");
            Ok(())
        }
    }
}

/// `crucible freeze`: writes the package's release, its compiled model, to
/// `releases/<version>.json` and records it in the lock. With `from`, the
/// package as it was at that git commit or tag.
fn freeze(package: &Path, out: Option<&Path>, from: Option<&str>) -> Result<(), String> {
    let checkout;
    let source = match from {
        Some(reference) => {
            checkout = package_at(package, reference)?;
            // Freezing needs no baseline, and one written for an older
            // layout, or not in the tree at that commit, would not load.
            let manifest = checkout.path().join("crucible.toml");
            if let Ok(text) = std::fs::read_to_string(&manifest) {
                let mut table: toml::Table = text
                    .parse()
                    .map_err(|error| format!("crucible.toml at {reference}: {error}"))?;
                if let Some(model) = table.get_mut("model").and_then(toml::Value::as_table_mut) {
                    model.remove("baseline");
                }
                let kept = toml::to_string(&table).map_err(|error| error.to_string())?;
                std::fs::write(&manifest, kept).map_err(|error| error.to_string())?;
            }
            checkout.path().to_path_buf()
        }
        None => package.to_path_buf(),
    };
    let loaded = crucible_lang::load_package(&source)?;
    let compiled = crucible_lang::compile(&loaded, None);
    let service = compiled.service.as_ref().ok_or_else(|| {
        format!(
            "{} does not compile:\n{}",
            from.map_or_else(
                || package.display().to_string(),
                |reference| format!("{} at {reference}", package.display())
            ),
            compiled.render()
        )
    })?;
    let releases = out.map_or_else(|| package.join("releases"), Path::to_path_buf);
    let compiler = format!("crucible {}", env!("CARGO_PKG_VERSION"));
    let path = crucible_lang::release::freeze(&releases, service, &compiler)?;
    println!(
        "froze {} {} into {}; point [model.baseline] path at it",
        loaded.namespace,
        service.version,
        path.display()
    );
    Ok(())
}

/// The package directory as it was at `reference`, checked out from its git
/// repository into a temporary directory: only the package's own files.
fn package_at(package: &Path, reference: &str) -> Result<tempfile::TempDir, String> {
    if reference.starts_with('-') {
        return Err(format!("`{reference}` is not a git commit or tag"));
    }
    let git = |args: &[&str]| -> Result<Vec<u8>, String> {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(package)
            .args(args)
            .output()
            .map_err(|error| format!("cannot run git: {error}"))?;
        if !output.status.success() {
            return Err(format!(
                "git {}: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Ok(output.stdout)
    };
    // The package's path inside its repository, as git names it.
    let prefix = String::from_utf8_lossy(&git(&["rev-parse", "--show-prefix"])?)
        .trim()
        .to_owned();
    let commit = String::from_utf8_lossy(&git(&[
        "rev-parse",
        "--verify",
        &format!("{reference}^{{commit}}"),
    ])?)
    .trim()
    .to_owned();
    // Full names, from the repository root: `git show` takes those.
    let listed = git(&[
        "ls-tree",
        "-r",
        "-z",
        "--full-name",
        "--name-only",
        &commit,
        "--",
        ".",
    ])?;
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let mut copied = 0;
    for name in listed
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
    {
        let name = String::from_utf8_lossy(name).into_owned();
        let Some(relative) = name.strip_prefix(&prefix) else {
            continue;
        };
        // What the compiler reads: manifests and model sources. Not older
        // releases, generated output or submodules.
        if !(relative.ends_with(".cru") || relative.ends_with("crucible.toml")) {
            continue;
        }
        let contents = git(&["show", &format!("{commit}:{name}")])?;
        let target = directory.path().join(relative);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        std::fs::write(&target, contents).map_err(|error| error.to_string())?;
        copied += 1;
    }
    if copied == 0 {
        return Err(format!("{} has no files at {reference}", package.display()));
    }
    Ok(directory)
}
