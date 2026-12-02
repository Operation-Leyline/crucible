# Crucible

[![CI](https://github.com/Operation-Leyline/crucible/actions/workflows/ci.yml/badge.svg)](https://github.com/Operation-Leyline/crucible/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/Operation-Leyline/crucible?sort=semver)](https://github.com/Operation-Leyline/crucible/releases)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)

**A contract-first API framework.** Describe your API once in a `.cru` model,
implement it on a fast Rust server runtime, and generate native clients in 14
languages, OpenAPI, reference docs, a service CLI, and infrastructure packages
from the same contract.

```mermaid
flowchart LR
    model["model/*.cru"] --> ir["Crucible IR"]
    ir --> server["Rust service bindings"]
    server --> runtime["crucible-server-runtime-rust<br/>HTTP · Lambda"]
    ir --> clients["Clients<br/>Rust · TypeScript · Python · Go · Java · C#<br/>Kotlin · Swift · Dart · PHP · Ruby · C++ · C · R"]
    ir --> docs["OpenAPI 3.1 · API reference"]
    ir --> tools["Service CLI · CDK · Terraform"]
```

Every generator reads the same lowered model, so nullability, constraints, HTTP
bindings, errors, pagination and timestamp formats mean the same thing on the
server and in every client.

## What it looks like

A model:

```
/// A greeting service.
service HelloService {
    version "1"
    protocol json
    operations [SayHello]
    errors [ValidationException, InternalServerException, UnknownOperationException]
}

/// Return a greeting for the supplied name.
operation SayHello {
    http POST "/hello" -> 200

    input {
        name: string { length 1.. }
    }

    output {
        message: string
    }
}
```

The handler you write. Input is already deserialized and validated; an empty
`name` never reaches it and the caller gets a modeled `ValidationException`
(HTTP 400):

```rust
impl SayHelloOperation for Service {
    async fn say_hello(&self, input: SayHelloInput) -> Result<SayHelloOutput> {
        Ok(SayHelloOutput {
            message: format!("Hello, {}!", input.name),
        })
    }
}
```

And the host:

```rust
crucible_server_runtime_rust::include_service!();

let service = Crucible::builder(hello_service::operations(Arc::new(Service)))
    .protocol(JsonProtocol)
    .build()?;
crucible_server_runtime_rust::host::http_on(service, listener).await
```

Generation runs in `build.rs`, so editing the model and running `cargo build`
is the whole loop. Rename an output member and the compiler points at the
handler that needs to change.

## Features

- **The Crucible language.** Services, resources with lifecycle roles,
  operations, structures, unions, enums, modeled errors, defaults, constraints,
  pagination, idempotency tokens, examples and custom metadata, with
  diagnostics that list every problem in one run.
  [Language reference](docs/idl/reference.md)
- **A Rust server framework.** A phased request pipeline, validation, error
  translation, structured logging, metrics, deadlines, middleware and typed
  interceptors, page tokens, idempotency receipts, typed permissions, and
  bearer/JWT/API-key auth. Hosts on HTTP or AWS Lambda.
  [Framework guide](docs/framework.md)
- **Idiomatic clients.** Public clients carry your service's name
  (`WeatherClient`), take native values and collections, and ship with a
  bundled runtime for transport, retries, auth and pagination.
  [Clients](#clients)
- **More from the same model.** OpenAPI 3.1, a human-readable API reference,
  a standalone service CLI, AWS CDK constructs, a Terraform/OpenTofu provider,
  an MCP endpoint, and a local API explorer.
- **API governance.** Build-time naming and documentation rules in
  `crucible.toml`, `crucible diff` for breaking-change checks in CI, and frozen
  API releases with per-version clients.
  [API policy](docs/api-policy.md) · [API versions](docs/api-versions.md)
- **Editor support.** `crucible-lsp` gives `.cru` files and `crucible.toml`
  diagnostics, completion, navigation, rename, formatting and quick fixes.
  Prebuilt binaries are on the
  [releases page](https://github.com/Operation-Leyline/crucible/releases);
  the [IntelliJ plugin](https://github.com/Operation-Leyline/crucible-intellij)
  bundles it for RustRover and IntelliJ IDEA.

## Quick start

You need [Rust](https://rustup.rs) 1.88 or newer. Cargo fetches Crucible
itself; there is no JVM or other runtime to install.

**Start from the template.** The
[Crucible service template](https://github.com/Operation-Leyline/crucible-service-template)
is a ready-to-use project: a `.cru` model with an API policy, a Rust service
with working handlers for an `Item` resource, an OpenAPI export, and CI. Select
**[Use this template](https://github.com/Operation-Leyline/crucible-service-template/generate)**
on GitHub, or:

```sh
gh repo create my-api --template Operation-Leyline/crucible-service-template --private --clone
cd my-api
cargo run
# Listening on http://127.0.0.1:8080
```

Then send the requests in `service/requests.http` from your IDE. The
template's README covers the layout and how to make it yours. For a fuller
project with frozen API releases, migrations, and generated Rust and Java SDKs
with consumer apps, see the
[service example](https://github.com/Operation-Leyline/crucible-service-example).

**Start smaller with the CLI.** Install a prebuilt CLI for macOS or Linux:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/Operation-Leyline/crucible/releases/download/v0.10.1/crucible-cli-installer.sh | sh
```

On Windows, run in PowerShell:

```powershell
Invoke-RestMethod https://github.com/Operation-Leyline/crucible/releases/download/v0.10.1/crucible-cli-installer.ps1 | Invoke-Expression
```

Then create and run a service:

```sh
crucible new hello-service
cd hello-service
cargo run
```

Open `hello.http` for sample requests, or visit `http://127.0.0.1:8080/explorer/`.
`crucible new my-client --client` creates a Rust client library.
If your terminal cannot find `crucible`, reopen it after installation.
The [quick start](docs/quickstart.md) includes the source-build alternative.

`crucible new` pins the generated project to the commit the CLI was built
from. The service is one crate, and its whole build script is:

```rust
fn main() {
    crucible_build::model("model")
        .server()
        .explorer()
        .policy("crucible.toml")
        .generate();
}
```

The [quick start](docs/quickstart.md) walks through changing the model and
adding an operation.

**Use the same compiler in CI.** Commit `Cargo.lock`, then add the shared
setup action. It selects the resolved Crucible commit, caches the matching
CLI, and adds it to PATH. Public tooling needs no App credentials:

```yaml
steps:
  - uses: actions/checkout@v4
  - uses: Operation-Leyline/crucible-actions/setup-crucible@10e6a2ae1ece1291f80498cc297ac2b429084dc8
  - run: crucible check model
```

Keep ordinary Cargo build/test steps for your service. If you declare SDKs
in `crucible-sdk.toml`, add `crucible sdk generate`. See
[shared setup inputs](https://github.com/Operation-Leyline/crucible-actions#inputs-and-outputs)
for nested workspaces and explicit compiler overrides.

## Clients

Generate a client from a model package (a directory with a `crucible.toml`
beside the `.cru` sources):

```sh
crucible check model --target ts
crucible generate ts model \
  --out generated/weather --package-name @example/weather \
  --endpoint https://api.example.com
```

`crucible generate <language> --help` lists each target's options. Generation
records the files it owns, keeps handwritten files, and removes obsolete ones,
so regenerating is always safe.

| Language | Generated package | Guide |
|---|---|---|
| Rust | Cargo SDK with its runtime dependency | [Rust](docs/clients/rust.md) |
| TypeScript / JavaScript | Fetch-based ESM package, no dependencies | [TypeScript](docs/clients/typescript.md) |
| Python | HTTPX package with sync and async clients | [Python](docs/clients/python.md) |
| Go | Go module using `net/http` | [Go](docs/clients/go.md) |
| Java | Java 17 Gradle / Maven package | [Java](docs/clients/java.md) |
| C# | .NET 8 NuGet project | [C#](docs/clients/csharp.md) |
| Kotlin | JVM / Android package with coroutines | [Kotlin](docs/clients/kotlin.md) |
| Swift | Swift package for Linux and Apple platforms | [Swift](docs/clients/swift.md) |
| Dart | Native VM and browser package | [Dart](docs/clients/dart.md) |
| PHP | Composer package | [PHP](docs/clients/php.md) |
| Ruby | Ruby gem | [Ruby](docs/clients/ruby.md) |
| C++ | C++20 CMake package | [C++](docs/clients/cpp.md) |
| C | C17 CMake package | [C](docs/clients/c.md) |
| R | R source package | [R](docs/clients/r.md) |

[Client setup and conformance](docs/clients.md) covers model preparation and
the shared retry contract; [build outputs](docs/build-outputs.md) covers
producing several named SDKs from one workspace, and
[SDK packaging](docs/sdk-packaging.md) covers publishing them.

## Other outputs

| Output | Command | Guide |
|---|---|---|
| JSON Schema 2020-12 | `crucible generate json-schema` | [JSON Schema](docs/json-schema.md) |
| OpenAPI 3.1 | `crucible generate openapi` | [OpenAPI](docs/openapi.md) |
| API reference (mdBook) | `crucible generate docs` | [Reference docs](docs/docs.md) |
| Service CLI | `crucible generate cli` | [Service CLI](docs/clients/cli.md) |
| AWS CDK constructs | `crucible generate cdk` | [Infrastructure](docs/infrastructure.md) |
| Terraform / OpenTofu provider | `crucible generate terraform` | [Infrastructure](docs/infrastructure.md) |
| MCP tools on your service | `.mcp()` in `build.rs`, then on the runtime builder | [MCP](docs/mcp.md) |
| Local API explorer | `.explorer()` in `build.rs`, then on the runtime builder | [Explorer](docs/explorer.md) |

`crucible generate cli` builds against a local Crucible checkout
(`--runtime-path`), and CDK and Terraform need deployment bindings
(`--bindings`); each guide shows the full setup.

## Documentation

Browse the [documentation index](docs/README.md) for all guides, references, and
design notes.

| Start here | |
|---|---|
| [Quick start](docs/quickstart.md) | Your first service, end to end |
| [Framework guide](docs/framework.md) | Architecture, request lifecycle, service layout, middleware recipes, testing, hosting |
| [Language reference](docs/idl/reference.md) | The `.cru` grammar, checks, permissions and policy rules |
| [Design and protocol](docs/design.md) | The model-to-IR pipeline and the Crucible JSON wire rules |
| [Authentication](docs/auth.md) · [Permissions](docs/permissions.md) · [Idempotency](docs/idempotency-receipts.md) | Built-in security and reliability features |
| [API versions](docs/api-versions.md) | Frozen releases, compatibility guards and versioned clients |
| [Stability](docs/stability.md) · [Migrating](docs/migrating.md) · [Changelog](CHANGELOG.md) | What is stable and how to upgrade |

The [service example](https://github.com/Operation-Leyline/crucible-service-example)
is a standalone project with API releases and SDK consumers. The
[weather example](e2e/) is a complete model, service and client tested over
HTTP, laid out the way the framework guide recommends.

## Status

Crucible is `0.x`. Patch releases never break the
[documented stable surface](docs/stability.md); a minor release may, but only
with a [migration](docs/migrating.md) entry and, for most changes, a
`#[deprecated]` shim kept for one minor. See the
[stability policy](docs/releases.md#stability-policy-for-0x). Pin the runtime
and `crucible-build` to the same release and upgrade them together.

Starting with 0.10.0, the library crates publish to crates.io. Services can also
depend on a Git release tag. The `crucible new` starter sets up the Git pins.

## Contributing

Issues and pull requests are welcome. Before changing code, read
[`AGENTS.md`](AGENTS.md) for crate boundaries, conventions and the full test
commands, and [`docs/framework.md`](docs/framework.md) or
[`docs/design.md`](docs/design.md) for the area you are touching.

```sh
cargo fmt --all
cargo clippy --all-targets -- -D warnings
cargo test
CRUCIBLE_BLESS=1 cargo test   # rewrite golden files after an intended output change
```

Generated output is checked in under `crates/*/tests/golden/`, so a generator
change shows up as a golden diff for review. Changes to the stable surface need
a [`CHANGELOG.md`](CHANGELOG.md) entry. Release procedure is in
[docs/releases.md](docs/releases.md).

## License

Crucible is licensed under the [Apache License, Version 2.0](LICENSE).
