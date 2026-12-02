# SDK packaging and releases

**Status: phase 1 built** (decisions below): the SDK file and its
resolver, `crucible sdk config|generate` with the `Cargo.lock` revision
check, Rust, TypeScript and Python metadata, `crucible.json` schema 2 with
`crucible-model.json`, and the change log (phase 1a); and releasing,
`crucible sdk plan|build|verify|publish` on npm, git, Cargo and PyPI channels with
Pigeon's version rule, imported releases and resumable publishing
(phase 1b, in `crates/crucible-sdk-release`). Sections and bullets marked
*(built)* exist; the rest is designed, not built. Before this design, a service got
complete native packages from `crucible_build` or `crucible generate`, and
then wrote its own scripts to make them publishable: package metadata,
versions, provenance, the "has anything changed" check, and the upload.
This document moves that work into Crucible. A service declares its SDKs
once. Crucible generates publishable packages, tests the built packages
in the service's own consumers, chooses each version, records where it
came from, and publishes the bytes it tested.

[SDK releases](sdk-releases.md) documents what is built today: the SDK
file, `crucible sdk config|generate`, and `tools/sdk_release.py`. It
becomes the whole guide to `crucible sdk` as the phases below land.

## What services do today

Pigeon and Leyline ship SDKs the same way. Each has a `codegen.sh` that
installs the Crucible CLI at the revision its service pins and runs
`crucible generate ts` and `crucible generate rust --client`, then a
`package_sdks.py` that edits what was generated. Pigeon also has
`tools/publish_rust_sdk.py` (with its tests) and two publish jobs in
`deploy.yml`. They fill these gaps:

| Need | Crucible today | Pigeon's workaround |
|---|---|---|
| Description, repository, license, authors | CDK only (`author`, `repository_url`, `license`); TypeScript can merge a `package.json` fragment; Rust's description is fixed (`Rust SDK for <service>`), Ruby's authors are `Package maintainers`, R's maintainer is `sdk@example.invalid` | string-replaces the generated `Cargo.toml`, rewrites `package.json` |
| Keep a package off public registries | nothing | inserts `publish = false`; sets npm `publishConfig` |
| README, crate docs | nothing | copies a README; prepends crate docs to `src/lib.rs` |
| Tests | none belong in the package | copies `sdk/rust/tests` and dev-dependencies into the crate |
| Version | a literal `.version(..)` per builder; defaults differ (the producer's Cargo version, the generator's version for Rust, a development version in the CLI) | if the hash changed, the higher of a declared floor and the last version plus a patch; a human raises the floor for a break |
| Provenance | `crucible.json` in 13 languages (generator version, service, service version, wire-schema digest); none in Rust; no generator revision or source commit | TypeScript: `contractHash` in `package.json`, beside the generated schema-1 `crucible.json`. Rust: `sdk-release.json`. The hash covers the compiled model, Pigeon's scripts, the README and tests, and the Crucible revision |
| "Unchanged, skip" | nothing | compares that hash with the one inside the last published tarball or tag |
| Release and publish | `tools/sdk_release.py`, in this repository only: a per-service recipe of native commands | several hundred lines of Python and YAML, including a git-tag publisher for the private crate |

Pigeon's comments record the lessons this design keeps: the next version
comes from what is published, not a run counter (moving a job reset its
counter and the publisher tried to re-mint an old version); provenance is
read from the published artifact, not from registry metadata (GitHub
Packages drops unknown `package.json` fields, so a hundred releases were
minted for nothing); a built artifact's bytes are not a contract (`tsc`
output varies); and clients are published only after the API they
describe is deployed.

## 1. Declaring SDKs

### The SDK file *(built)*

A service declares its releasable SDKs in `crucible-sdk.toml`, in its own
repository. The file names the model it generates from: a `.cru` package.

```toml
# crucible-sdk.toml, at the root of the Pigeon repository
schema_version = 1
model = "model/api"                     # a .cru package
# service = "vip.mailpigeon#Pigeon"     # when the model has several

[defaults]                              # every SDK below, unless it sets its own
repository = "https://github.com/Operation-Pigeon/pigeon"
private = true

[sdk.ts]
package = "@operation-pigeon/sdk"
endpoint = "https://api.mailpigeon.vip"
out = "generated/pigeon-sdk-ts"
channel = { npm = "https://npm.pkg.github.com", access = "restricted" }

[sdk.rust]
package = "pigeon-sdk"
version = "0.2.0"                       # a floor: see Versions
description = "Generated Pigeon API client. Do not edit; see Operation-Pigeon/pigeon model/api/."
repository = "https://github.com/Operation-Pigeon/mailpigeon-rs"
readme = "sdk/rust/README.md"
out = "generated/pigeon-sdk-rust"
test = [["cargo", "test", "--locked", "--manifest-path", "sdk/rust-tests/Cargo.toml"]]
lockfiles = ["sdk/rust-tests/Cargo.lock"]
channel = { git = "git@github.com:Operation-Pigeon/mailpigeon-rs.git", tag = "v{version}", adopt = ["tests", "docs", "Cargo.lock", "sdk-release.json", ".gitignore"] }
```

It is not a table in the model package's `crucible.toml`. Output paths, tests and channels
belong to the service repository, not to the API contract. And a `.cru`
manifest refuses unknown keys, so an `[sdk]` table would break every older
compiler that reads the model.

Rules:

- **Paths and names.** Paths are relative to the SDK file. Each
  `[sdk.<name>]` is one SDK, named like a build output (lowercase letters,
  digits, hyphens). `[defaults]` holds only the common keys, so an SDK
  name cannot collide with a key.
- **`language`** defaults to the SDK's name when that is a language
  (`rust`, `ts`, `python`, ... as `crucible generate` spells them), so
  `[sdk.java-internal]` sets `language = "java"` and
  `audience = "internal"`.
- **`api_version`** *(built)* makes the SDK a line of that supported
  release of a `.cru` service ([api-versions-clients.md](api-versions-clients.md#5c-one-sdk-line-per-release),
  decision 76): it is generated from the current model as the release
  sees it, sends the release in `Crucible-Version` and records it as
  `serviceVersion`. Unset, the SDK is the current release's. A line has
  its own name, so it names its language: `[sdk.ts-v1]` sets
  `language = "ts"` and `api_version = "v1"`, with its own `out`,
  channel and tag. A release the model does not serve is an error at
  `sdk.<name>.api_version` naming the supported ones, when the SDK is
  generated; a sunset release is served until its migration is removed.
  Whether a line shares a package name with the current one is the
  publisher's choice.
- **`package`** is what the language's builder `.package(..)` sets: the
  Cargo, npm, Python, Ruby or R package, or for Java and Kotlin, the Java
  package.
- **Other language keys** are the generator's own options in snake case:
  `group_id`, `artifact_id`, `package_id` (C#), `module_name`,
  `namespace`, `prefix` (C), `module_path` (Go), `client_name`,
  `endpoint`, `middleware`, `package_json`, and
  `runtime = { git = "..", rev = "..", version = ".." }` for Rust.
- **Errors.** A language key the language does not take is an error at
  that key: Rust takes no `endpoint`. A common key with no native field is
  dropped (see the mapping below). Every error in the file is reported in
  one run.
- **`endpoint`** may be `{ env = "NAME" }`, read when generating and
  recorded in the effective configuration. Leyline computes its endpoint
  from `infra/deployment.json`, so its CI sets the variable from that
  file.
- **Release settings.** `test`, `lockfiles` and `channel` are read only by
  `crucible sdk`. A channel URL that carries a password or token is an
  error; a user name such as `git@` is fine.

### One resolver *(built)*

`crucible_codegen::sdk::resolve` turns the file into each SDK's effective
configuration. `crucible sdk config --json` prints it, and its digest goes
into the release record.

- `crucible sdk generate` writes every declared SDK to its `out`, at the
  CLI's current development versions: `0.0.0-dev` (TypeScript, Dart,
  Swift, C#), `0.0.0.dev0` (Python), `0.0.0-SNAPSHOT` (Java, Kotlin),
  `0.0.0` (Ruby, PHP, C, C++, R), the generator's version (Rust), none
  (Go).
  Development guides do not claim a published Git tag: the development
  package version is not an SDK release version. Release guides expand the
  channel's tag template with the selected SDK release version.
- `crucible generate <language>` takes the common keys as flags, for ad
  hoc generation.
- Neither reads a registry or picks a version, and a declared SDK takes
  nothing from a Cargo package's `CARGO_PKG_*`.

**One compiler for SDKs and server** *(built)*. When the service's `Cargo.lock`
resolves `crucible-build` or `crucible-server-runtime-rust` from Git,
`crucible sdk` refuses to run at any other revision, and names the one to
install. `setup-crucible` reads that revision from the lock automatically
(section 5). This
replaces `codegen.sh`'s install-per-revision.

**Build scripts (phase 3).** `model.sdks("../crucible-sdk.toml")` writes
the declared SDKs from `build.rs`, and refuses a file whose `model` is not
the builder's source. A builder call naming a declared SDK is an error, so
the build script and the release cannot drift *(built: any client builder
call whose output name an SDK file found from the producer's directory
declares)*. Builder-only SDKs keep
today's options and defaults (`CARGO_PKG_VERSION` included) and gain the
common setters, but `crucible sdk` never releases them. `CdkOutput`'s
`author`, `repository_url` and `license` become deprecated aliases of
those setters.

The common keys live in one `PackageMetadata` in
`crucible-codegen-common`, which every client generator already depends
on. Rust, TypeScript and Python use it to set native manifest fields.

There is no general escape hatch for native manifests. Crucible owns the
generated manifest, and a hatch could override the version, the
provenance or `private`. A key is added to the generator when a real need
appears. TypeScript's existing `package_json` stays, merged last. It
cannot set the name, version, `crucible`, `files`, `private` or
`publishConfig`.

### The common keys *(built for Rust, TypeScript and Python)*

| Key | Meaning |
|---|---|
| `description` | one paragraph; unset, each language keeps the description it generates today |
| `repository`, `homepage`, `documentation` | URLs |
| `license` / `license_file` | an SPDX expression, or a file copied into the package as `LICENSE` |
| `authors` | `Name <email>` strings; the first is the maintainer where one is required |
| `readme` | a Markdown file copied into the package as `README.md`, in place of the generated one (every language) |
| `agents` | a Markdown file copied into the package as `AGENTS.md`, in place of the generated one (every language) |
| `keywords` | where the ecosystem has them, checked against its rules (crates.io: at most 5, at most 20 characters, ASCII letters, digits, `_`, `-`, `+`, starting with a letter); a keyword that breaks them is an error |
| `private` | never a public registry: a channel must be named and must not be a public default (registry.npmjs.org, crates.io, pypi.org, ...), and the package carries the native guard |
| `provenance` | `"full"` (default) or `"minimal"` (section 4) |

An SDK with `audience = "internal"` is refused on a public channel,
whatever `private` says.

| Ecosystem | description / URLs | license | authors | readme | keywords | private, channel |
|---|---|---|---|---|---|---|
| Rust | `Cargo.toml` `description`, `repository`, `homepage`, `documentation` | `license` / `license-file` | `authors` | `readme`; crate docs are `#![doc = include_str!("../README.md")]` | `keywords` | `publish = false` (git channel), `publish = ["<registry>"]` |
| TypeScript | `package.json` `description`, `repository`, `homepage` | `license` | `author`, `contributors` | `README.md` in `files` | `keywords` | `publishConfig.registry`, `.access`; `"private": true` when unpublishable |
| Python | `[project]` `description`, `urls` | PEP 639 `license`, `license-files` | `authors` | `readme` | `keywords` | classifier `Private :: Do Not Upload` |

The remaining languages are mapped in the [appendix](#appendix-the-other-ecosystems).

## 2. What never goes in a generated package

A generated package holds exactly what the generator emits from the model,
the generator and the options above, plus the README and license files
those options name: never service tests, examples, extra dependencies or
handwritten sources. Its `.crucible` manifest owns every generated file
and refuses to replace one Crucible did not write, and a release builds in
a fresh directory.

- **"Unchanged" stays a comparison of what Crucible emits** (section 4),
  so no service script needs hashing. Pigeon hashes its scripts and
  `sdk/rust` only because they edit the package.
- **Tests belong to the service.** They change with it, need its fixtures
  and dev-dependencies, and run in its CI. In the crate, `tests/` and
  `[dev-dependencies]` would ship to every consumer.
- **A consumer tests what consumers use:** the public API, from outside,
  as the template's `client/` does. A break such as 0.6.0's
  `#[non_exhaustive]` fails there first, and at release it runs against
  the release build (section 5).
- **No lockfile.** Dependents ignore a library's `Cargo.lock`; the tested
  lock is the consumer's, committed with it.

Pigeon's `sdk/rust/tests/wire.rs` moves, unchanged, into a `sdk/rust-tests`
crate with a path dependency on the SDK's `out`.

## 3. Versions

### The rule *(built)*

Each SDK has its own line, since a generator change can touch one
language and channels differ. Its version is chosen against its last
release on its channel:

1. **Unchanged** (section 4), and the floor is not above the last
   version: no release.
2. Otherwise the version is the highest of: the last version raised by the
   change's kind, the SDK's `version` floor, and anything `--bump` asks for.

| Change | `0.y.z` | `x.y.z`, x ≥ 1 |
|---|---|---|
| breaking | `0.(y+1).0` | `(x+1).0.0` |
| additive | `0.y.(z+1)` | `x.(y+1).0` |
| patch | `0.y.(z+1)` | `x.y.(z+1)` |

These are Cargo's and npm's caret rules. 1.0 is never computed; raising
the floor to `1.0.0` makes it.

The planner combines the generator change log with the model check below.
The version floor and any explicit `--bump rust=minor` can raise the
result. For a `.cru` service, it warns when `serviceVersion` changed
since the last release and suggests `--bump major`. On an SDK line,
the service version is fixed.

**First release.** An empty channel looks the same as a private channel
read without credentials: npm answers 404 to both. So the first release
needs `--first-release <name>`, and takes the floor or `0.1.0`. A channel
that cannot be read fails the plan; it never counts as empty.

### Evidence for the kind (phase 2)

Model compatibility is evidence about an SDK's API, not all of it: a
language can break on an addition the model check passes, and generator,
runtime, configuration and toolchain changes never reach the model. So the
plan collects every signal, and the kind is the strongest one:

| Signal | Kind |
|---|---|
| a `.cru` service's `version` changed, even with an empty migration | breaking |
| `crucible diff` of the last release's model against the current one reports a finding | breaking |
| a generator change entry for this language since the last release | the entry's kind |
| a changed package coordinate, `client_name`, `module_name`, namespace or prefix | breaking |
| a public-API check of the language's output against the last release reports a break (Rust: `cargo-semver-checks`) | breaking |
| the public surface grew without a finding: an operation, shape, member, enum value or error | additive |
| anything else: documentation, metadata, README, runtime pin, fixes | patch |

- **A changed `version` is a major,** as decision 57a
  says. The new SDK sends a release that an older server refuses with
  `400` ([api-versions-clients.md](api-versions-clients.md)), so moving to
  it must be the consumer's choice, not a caret update.
- **The model check always runs both families, at error.** The service's
  `[compatibility]` settings tune its build, not its releases. An
  excepted finding is still a break: the exception only lets it compile.
  *(Built: `crucible sdk plan` compares the last release's
  `crucible-model.json` with the SDK's model now, its line's for an SDK
  line, and a finding is a `model-break` reason that makes the release
  breaking. A snapshot this crucible cannot read needs `--bump`, as a
  release without one does where the plan must judge it (an SDK line,
  below); a current-release SDK without one is not compared yet.)*
- **Both models are seen as the SDK's audience sees them,** so a change to
  `@internal` API never moves an external SDK.
- **The baseline is the snapshot the last release carries.** Every package
  holds its audience's compiled model, `crucible-model.json` (section 4).
  The plan compares it with the current model, as the compatibility guard
  compares a frozen release that an older compiler may have written. The
  old model is never recompiled, which is the snapshot format's own rule.
  Old sources may not compile with today's compiler (0.6.0 changed `.cru`
  semantics), and Leyline's JSON AST is untracked build output.
  - Releases made before packages carried the snapshot fall back to
    compiling the model at their recorded source commit, fetched alone
    (`git fetch --depth 1 origin <sha>`).
  - If that fails, or no commit was recorded, the plan needs `--bump`.

**Generator change entries.** Crucible keeps a reviewed log,
`crates/crucible-codegen-common/sdk-changes.toml`, of generator and runtime
changes that move generated SDKs: each entry has an increasing `id`, its
languages, a kind (`breaking`, `additive`, `patch`) and a summary. 0.6.0's
`#[non_exhaustive]` types are a `breaking` Rust entry. The Rust SDK
re-exports its whole runtime (`pub use crucible_client_runtime_rust as
runtime`), so any change to that runtime's public API is a Rust entry; the
bundled runtimes' public APIs and minimum toolchain versions count the
same way. Entries are per language, not per feature: a coarse entry can
bump an SDK that never touches the changed code, but never misses a break.
They are ordered by `id`, not by Crucible version, because services pin
Crucible by Git revision and the workspace version moves only at a
release. The generator embeds the log, and the release artifact's root
`crucible.json` records the highest `id` as `generatorChanges`. The
planner uses the strongest entry strictly above that counter for the
SDK's language, including entries with `languages = ["*"]`. If no entry
matches, a content change is a patch. When the artifact's counter is
missing or newer than the running generator's, a changed release or
higher version floor needs an explicit `--bump`. Unchanged content at
the same floor still skips the release. Older SDKs that shipped without
a counter need this explicit bump once. Their next release records the
new baseline.

The *stable-surface diff* checklist in
[releases.md](releases.md) gains the rule: a PR that changes a generator's
public output or a runtime's public API adds an entry.

**Per-release SDK lines** *(built: [api-versions-clients.md](api-versions-clients.md#5c-one-sdk-line-per-release),
phase 5c)*. An SDK with `api_version` is a line of an older release, with
its own identity on its channel (a package, tag prefix or dist-tag); only
the current line should move npm's `latest`. Its `serviceVersion` is its
release in every release it makes, so the "`version` changed" signal
never fires on it, and its releases are classified by the other signals:
an excepted break that reaches the release's projection is a major of
that line, found by the model check above *(built)*. Rust, TypeScript and
Python packages carry `crucible-model.json`. A line in another language
has no snapshot to compare: its next release is
never planned on its own, but needs `--bump <name>=patch|minor|major`
*(built)*.

### Planned state and published state *(built)*

- **The channel says what is published.** Each plan reads it again:
  versions, and the `crucible.json` and `crucible-model.json` inside the
  latest artifact (the npm tarball, the tag's tree, the Cargo archive, or a
  Python distribution).
- **The release directory says what was planned and built.** `plan.json`,
  immutable once built, records each SDK's baseline (version and artifact
  digest), chosen version and why, effective configuration and digest,
  generator version, revision and change `id`, runtime and tool versions.
- **Publishing resumes, and stops on a moved channel.** Before each
  upload, `publish` looks at the channel:
  - If the plan's own version is already there with the same artifact
    bytes, that upload is done. For npm, `dist.integrity` matches the
    tarball's; for git, the tag's tree matches the package's paths. For PyPI,
    the wheel and sdist must both match. For Cargo, the index checksum matches
    the tested `.crate`. When only one matches, Crucible
    checks the original baseline and uploads the missing distribution. This
    covers a rerun job that lost its `publication.json`.
  - Otherwise, if the latest release is not the plan's baseline,
    `publish` stops and asks for a new plan.

  `publication.json` journals completed uploads, and workflows serialize
  with a `concurrency:` group, so two runs never pick the same version.
- **No SDK version lock is committed.** A lock written after each publish
  needs CI to push to the service's main branch, and it disagrees with the
  channel whenever a publish half-fails. Pigeon releases after every
  deploy, so a release PR per merge would double its merges. A release-PR
  flow (release-please) suits services that release by hand. The floor
  and `--bump` are the source-controlled intent; `plan.json` records the
  rest.

## 4. Provenance

Rust, TypeScript and API reference packages carry `crucible.json` and
`crucible-model.json` at the package root. Other SDK release packages
record the generator change counter in a schema-1 root `crucible.json`.
Cargo includes the root provenance files, and npm's `files` lists both
for TypeScript SDKs. Python packages place both files inside the importable
module in wheels and source distributions. The generated source tree also
keeps both files at its root for Git channel readers. A full schema-2
record looks like this.

```json
{
  "schemaVersion": 2,
  "generator": "crucible",
  "generatorVersion": "0.7.0",
  "generatorRevision": "7cc3682c4f…",
  "generatorChanges": 14,
  "language": "rust",
  "package": "pigeon-sdk",
  "packageVersion": "0.2.1",
  "audience": "external",
  "service": "vip.mailpigeon#Pigeon",
  "serviceVersion": "2026-10-01",
  "schemaSha256": "4c0a…",
  "configSha256": "51d2…",
  "contentDigest": "crucible-content-1:sha256:e83f…",
  "source": { "repository": "https://github.com/Operation-Pigeon/pigeon", "commit": "20ccb55…" }
}
```

- **`generatorRevision`** is the verified Git revision the generator was
  built from, when it has one. **`generatorChanges`** is the change log's
  highest `id`. **`configSha256`** digests the effective configuration.
- **`crucible-model.json`** is the model as the SDK's audience sees it,
  written by `snapshot::write_contract` *(built)*: the release snapshot
  format (`format`, `compiler`, `service`: the audience-projected IR,
  without older API versions), as compact JSON of the typed contract:
  without documentation (every `docs` string and example `docs`) and without the raw trait maps, which repeat the typed
  IR; no compatibility comparison reads either. The external projection
  itself keeps only standard raw traits that cannot name what it removed.
  It is the API the package already exposes, so an external SDK reveals
  nothing `@internal`; `snapshot::read` reads it like any snapshot.
- **`source`** is written by `crucible sdk build` only, from the Git
  checkout holding the SDK file. Every configured input (the model, the
  SDK file, a README or license file) must be tracked and unmodified, so
  `source.commit` reproduces it. An untracked or modified input fails the
  build, unless `--allow-dirty`, which records `"dirty": true` in
  provenance. Development exports carry no `source`. Today's files have no `schemaVersion` and read as 1.
- **`provenance = "minimal"`** omits `source` and `generatorRevision`
  from the package record and omits links to the Crucible repository and
  client guides from generated SDK guides. Configured service links remain.
  Set it in `[defaults]`, or override it per SDK or in `[docs]`. A minimal
  `[docs]` package also omits Crucible's client guide links for every SDK
  it describes. The build's `plan.json` keeps the source repository
  and commit, plus the generator revision when available.
  Git distribution commit messages also omit the service commit in
  minimal mode. Publication writes to the configured distribution
  channel only. The service repository can use `contents: read` in
  both modes. If a provenance-only change needs to replace the current
  published artifact, raise the SDK's version floor to trigger a release.

**Content digest.** `contentDigest` covers the package's files as
*generated*, except `crucible.json`, `crucible-model.json` and
`.crucible`. It is recorded in `crucible.json`, so it can be compared even
when a built archive holds something else: npm's holds `dist/`, not
`src/`. The format is versioned:

- the label `crucible-content-1` or `crucible-content-2`, then one record
  per file, sorted by path bytes. The Python format uses
  `crucible-content-2` and also excludes
  `src/<module>/crucible.json` and `src/<module>/crucible-model.json`;
- each record is the path's length as 8 bytes big-endian, then the path
  (UTF-8, relative, `/`-separated, no `.` or `..` segments), then the
  content's length the same way, then the content, then one byte that is
  1 for an executable file and 0 otherwise;
- text is LF: generators emit LF, and a copied README or license is
  normalized from CRLF when copied, before it is written or hashed;
- symlinks, absolute paths, timestamps and environment data cannot appear:
  the writer refuses symlinks. A release refuses a local `runtime_path`
  unless a Cargo registry channel replaces it with its registry dependency;
- a change to any of these rules is a new label, never a silent change.

The model snapshot is left out because a newer compiler may write the same
model differently; the API reaches the digest through the generated code.

**Unchanged** means that, generated from the current inputs at the *last
release's* version, the package's content digest equals that release's.
Generating at the old version keeps version-dependent output (a Go
module's `/vN`) comparable, for one more emit of a few milliseconds. The
copied README and license are content, so editing either releases a
patch. A last release without a schema-2 `contentDigest` (every release
before this design) counts as changed once. Built archives are never
compared for "unchanged", and no service script is hashed.

### Refreshing generator provenance after ignore-file creation

Generator provenance is a build-time snapshot. To keep incremental builds
fast and bounded, Cargo watches existing ignore files and relevant source
trees. Dirty state uses Git's tracked and nonignored untracked status for
`crates/`, `Cargo.toml`, and `Cargo.lock`.
Creating a previously absent root `.gitignore` or global ignore file
can change Git's classification without changing a watched input. Cargo
can then reuse the previous dirty or clean snapshot. Watching absent files
would rerun the build script on every build; watching their checkout or home
parents would recursively scan unrelated files.

After creating such a file, refresh provenance in the Crucible workspace
that builds the generator:

1. Keep the same `CARGO_TARGET_DIR`, profile, and target settings used for
   that generator. For a default development build, run:

   ```bash
   cargo clean -p crucible-revision
   cargo build -p crucible-cli
   ```

   For a release build, pass `--release` to both commands. For a custom
   profile or cross-compilation target, pass the matching `--profile` and
   `--target` options to both. Rebuild the package that embeds the generator
   if it is not `crucible-cli`.
2. Run the rebuilt binary from that target directory. Replace any installed
   or copied generator you intend to use with the rebuilt binary.

A copied or preinstalled binary retains its compiled provenance snapshot.
Cleaning a workspace does not update it. Never treat an old dirty binary
as verified merely because the current checkout is clean: its compiled
source may differ from that checkout.

## 5. Releasing: `crucible sdk` *(built for npm, git, Cargo and PyPI channels)*

```sh
crucible sdk config   [--sdk <name>]... [--json]                 # effective configuration
crucible sdk describe [--sdk <name>]... [--out <file>]           # crucible.sdks/1, for docs sites
crucible sdk generate [--sdk <name>]...                          # development exports, to each `out`
crucible sdk plan     [--sdk <name>]... [--json] [--first-release <name>] [--bump <name>=<kind>]
crucible sdk build    --out target/sdk-release [the plan's options]
crucible sdk verify   target/sdk-release
crucible sdk publish  target/sdk-release [--sdk <name>]... [--execute]
```

Each reads `crucible-sdk.toml`, found in the current directory or the
nearest parent (`--file` names another).

**`plan`** prints each SDK's last version, change, next version and why,
and writes nothing; in pull requests it shows the release a merge will
cause. An SDK with no channel is generated and built, but not versioned:
it takes its floor or the development version.

**`build`** builds what the plan chose, and tests it:

1. **Package.** Generates each SDK at its version into
   `target/sdk-release/<name>/package`, stamps provenance, and runs the
   ecosystem's packaging with pinned tools. A release build pins the exact
   TypeScript compiler. The tool versions go into `plan.json`, and any
   lockfile the packaging creates is kept beside the artifact.

   | Language | Build | Artifact |
   |---|---|---|
   | TypeScript | `npm install --ignore-scripts`, `npm run build`, `npm pack --ignore-scripts` | `.tgz`, with `dist/` |
   | Python | `python3 -m build` | wheel and source distribution |
   | any, git channel | none | the package tree, archived |
   | Rust, Cargo registry | `cargo package --allow-dirty --no-verify` | `.crate` |

2. **Point `out` at the release.** The SDK is regenerated at the release
   version into its `out` through the `.crucible` writer, which owns those
   files: nothing else in `out` is touched, and the next
   `crucible sdk generate` replaces them again. A Cargo consumer's path
   dependency now resolves to the sources being released.
3. **Reconcile lockfiles.** The development export and the release differ
   only in the SDK's version, since the same generator pins the same
   runtime. In each file named by `lockfiles`, `build` rewrites the SDK's
   own entry; a path package's entry has no source or checksum, so its
   `version` is the only field that moves. `--locked` then passes, and the files are restored afterwards. An npm
   consumer runs `npm ci`, then `npm install --no-save {artifact}`, so its
   lockfile is untouched.
4. **Test.** Runs the SDK's `test` commands: argument arrays, never a
   shell. `{artifact}` is the built archive and `{package}` the package
   directory. For Python, `{artifact}` names the wheel and `{sdist}` names
   the source distribution.
5. **Record.** Writes `release.json`: each SDK's version, change, reasons
   and digests, and each artifact's SHA-256 and size. Python release records
   list both distributions and their publication bundle.

A failed test leaves the directory for inspection and writes no
`release.json`. **`verify`** re-hashes every artifact against
`release.json`, so the directory can move between jobs.

`crucible sdk describe` and the packaged API reference emit
`crucible.sdks/1` with a boolean `public` per SDK. It is true for an
external, non-private SDK on a Git channel, an npm channel with public
access, the crates.io channel, or a public PyPI or TestPyPI channel. With access omitted, an unscoped package on
`registry.npmjs.org` counts as public. Set `access = "public"` to
declare a scoped npm package public. For Git, set `private = true` when access to the
distribution repository is restricted. Crucible uses the configured flag
without checking remote repository permissions. An SDK without a channel
has `public: false`. The separate `released` field records whether the
description names a released version.

**`publish`** prints its commands unless `--execute`. For each SDK it
checks the channel (section 3), uploads, and journals the upload:

| Channel | Syntax | Publishes with |
|---|---|---|
| npm registry | `{ npm = "<registry url>", access = "restricted", dist_tag = "latest" }` | `npm publish <tgz> --ignore-scripts`, the tested tarball |
| git tags | `{ git = "<url>", branch = "main", path = ".", tag = "v{version}", adopt = [..] }` | clone; write the package's paths and remove what the previous `.crucible` lists; commit, tag, and `git push --atomic` the branch and tag; never re-tags |
| Cargo registry | `{ cargo = "<registry name>" }` | `cargo publish --no-verify` from the tested tree. Cargo repackages, so `publish` then checks the index's checksum against the tested `.crate`; a mismatch fails the release |
| Python index | `{ pypi = "<repository url>" }` | `python3 -m twine upload --non-interactive` of the tested wheel and sdist |

For crates.io, set `channel = { cargo = "crates-io" }`. The SDK must
be external and public. The generated manifest allows publishing to that
registry and pins `crucible-client-runtime-rust` to the exact compiler version
on crates.io. Publish the matching runtime and `crucible-wire` before
building the SDK release. Development exports for Cargo registry channels
use the same pin by default. Set `runtime` for a Git runtime or `runtime_path`
for a local runtime checkout with `sdk generate`. Consumer tests can use a
Cargo patch in the consumer workspace when testing a local runtime.

For an alternative registry, set a name such as
`channel = { cargo = "company" }` and configure its HTTPS sparse index with
`CARGO_REGISTRIES_COMPANY_INDEX=sparse+https://registry.example/index/`.
The index's `config.json` supplies the download and publish endpoints.
Set `CARGO_HTTP_CAINFO` to a PEM CA bundle for a private CA. The
planner includes yanked stable versions, since those versions remain
reserved. An index 404 requires `--first-release rust`.

The build checks that the `.crate` includes the two provenance files and
records its checksum alongside the source tree archive. Cargo packaging
skips the built-in compilation check. The configured consumer tests can
exercise the generated tree or the `.crate` through `{artifact}`.
Use the same Cargo version in the publish job. Crucible repackages with the
lockfile from the tested archive and checks its checksum before uploading.
After uploading, Crucible confirms that the sparse index reports that
checksum. Supply `CARGO_REGISTRY_TOKEN` for crates.io or
`CARGO_REGISTRIES_COMPANY_TOKEN` for the example alternative registry.
For crates.io [Trusted Publishing](https://crates.io/docs/trusted-publishing),
configure the GitHub Actions publisher and grant the job `id-token: write`.
When the explicit token is absent, Crucible exchanges the workflow identity
for a short-lived Cargo token and requests its revocation after the upload.

For [npm Trusted Publishing](https://docs.npmjs.com/trusted-publishers/),
use npm 11.5.1 or later and Node.js 22.14.0 or later. Configure the public
package's publisher on npm and grant the GitHub Actions job
`id-token: write`. With both GitHub OIDC variables available and no
registry token in `.npmrc`, Crucible adds `--provenance` to
`npm publish`. Use a registry-scoped token for other npm registries or to repair an npm dist-tag
on a resumed release.

For PyPI, set `channel = { pypi = "https://upload.pypi.org/legacy/" }`.
For TestPyPI, use `https://test.pypi.org/legacy/`. Crucible reads the
public JSON API and selects the latest stable version. That includes
yanked releases because their versions are already reserved. Within that
version, Crucible prefers an unyanked distribution and chooses a wheel
when equally eligible. For a custom HTTPS repository, Crucible reads the
Simple API in JSON or HTML. It looks for
`simple/<normalized-package>/` beside the upload endpoint. For example,
`https://packages.example/team/legacy/` uses
`https://packages.example/team/simple/my-sdk/`. A private SDK or one with
`audience = "internal"` requires a non-public index.

Install `build` in the build job and `twine` in the publish job. The
publish job can supply `TWINE_PASSWORD` or `PYPI_TOKEN`. The username
defaults to `__token__` and can be overridden with `TWINE_USERNAME`.
On a custom index, these credentials also cover reads on the upload
origin. Set `TWINE_CERT` to a PEM CA bundle when the index uses a private CA.

For GitHub Actions [Trusted Publishing](https://docs.pypi.org/trusted-publishers/),
configure the publisher on the index and grant `id-token: write` to the
publish job. With no explicit token, Crucible requests an OIDC identity
token for the index's audience and exchanges it for a short-lived upload
token. Dry runs only read the index and print the planned upload.

The git channel is `publish_rust_sdk.py` generalized: it serves private
crates, and it is the native channel for Go, Swift and PHP (`path` and a
tag prefix such as `go/v{version}` put a module in a subdirectory). The
package's own paths are always written. A distribution tree with no
`.crucible` predates Crucible and is adopted once: `adopt` lists the other
paths the old publisher owned, which are removed; everything else
(`NOTICE`, workflows) stays. GitHub Packages is an npm (or Maven) registry
URL.

A Git channel can set `install_url` to a credential-free HTTP(S) consumer
URL, typically HTTPS with a Git credential manager, while publishing still
uses `git`:

```toml
channel = { git = "git@github.com:example/weather-rs.git", install_url = "https://github.com/example/weather-rs.git", tag = "sdk-v{version}" }
```

Generated installation guidance uses `install_url` when set, otherwise the
channel's Git URL. Crucible does not infer a URL from a custom README or
convert an SSH publishing URL to HTTPS. A configured README replaces only
the README; set `install_url` to keep the generated `AGENTS.md` consistent
with its installation instructions.

For Cargo, an SCP remote such as `git@host:team/sdk.git` becomes
`ssh://git@host/~/team/sdk.git`, preserving the path relative to the SSH
user's home. An explicit absolute path such as `git@host:/team/sdk.git`
stays absolute as `ssh://git@host/team/sdk.git`.

**Credentials stay in the environment,** where the native tools and
Crucible's channel readers both find them: `NODE_AUTH_TOKEN` (through the
`.npmrc` `actions/setup-node` writes), `CARGO_REGISTRY_TOKEN` or
`CARGO_REGISTRIES_<NAME>_TOKEN`, `TWINE_*`, and Git's SSH agent or
credential helper. Planning reads the channel, so the building job needs
read access too. Crucible downloads a tarball or `.crate` itself, over
HTTPS only. On a redirect it sends a channel credential only to the same
scheme, host and port, and never over plain HTTP. It never prints or
records a credential.

**CI builds once, tests, then publishes those bytes**, after the deploy.
A client ahead of its API breaks everyone who installs it, and an older
server refuses an unknown release ([api-versions-clients.md](api-versions-clients.md)).

The shared [setup action](https://github.com/Operation-Leyline/crucible-actions)
reads the service's `Cargo.lock`, installs and caches the matching CLI, and
adds `crucible` to PATH. Public Crucible tooling needs no App credentials.
Channel credentials are still needed for private SDK packages.

Add these SDK jobs alongside your existing deployment job. Make deployment
depend on `sdk`, and make `sdk-publish` depend on both `sdk` and that deployment
job (named `deploy` below). The deployment itself is service-specific and is
not shown:

```yaml
concurrency: { group: sdk-release, cancel-in-progress: false }
jobs:
  sdk:
    runs-on: ubuntu-24.04
    # Planning reads the channels: package read access and a git-channel key.
    permissions: { contents: read, packages: read }
    outputs: { crucible-ref: '${{ steps.crucible.outputs.revision }}' }
    steps:
      - uses: actions/checkout@v4
        with: { ref: '${{ github.event.workflow_run.head_sha || github.sha }}' }
      - id: crucible
        uses: Operation-Leyline/crucible-actions/setup-crucible@10e6a2ae1ece1291f80498cc297ac2b429084dc8
      - uses: actions/setup-node@v4
        with: { node-version: '22', registry-url: 'https://npm.pkg.github.com' }
      - uses: webfactory/ssh-agent@<pinned sha>
        with: { ssh-private-key: '${{ secrets.SDK_READ_KEY }}' }
      # Install the language toolchains required by your declared consumer tests.
      - run: crucible sdk build --out target/sdk-release
        env: { NODE_AUTH_TOKEN: '${{ secrets.GITHUB_TOKEN }}' }
      - uses: actions/upload-artifact@v4
        with: { name: sdk-release, path: target/sdk-release }
  sdk-publish:
    needs: [sdk, deploy]
    runs-on: ubuntu-24.04
    environment: sdk-publish
    permissions: { contents: read, packages: write }
    steps:
      - uses: actions/download-artifact@v4
        with: { name: sdk-release, path: target/sdk-release }
      - uses: Operation-Leyline/crucible-actions/setup-crucible@10e6a2ae1ece1291f80498cc297ac2b429084dc8
        with: { crucible-ref: '${{ needs.sdk.outputs.crucible-ref }}' }
      - uses: actions/setup-node@v4
        with: { node-version: '22', registry-url: 'https://npm.pkg.github.com' }
      - uses: webfactory/ssh-agent@<pinned sha>
        with: { ssh-private-key: '${{ secrets.SDK_PUBLISH_KEY }}' }
      - run: crucible sdk verify target/sdk-release
      - run: crucible sdk publish target/sdk-release --execute
        env:
          NODE_AUTH_TOKEN: '${{ secrets.GITHUB_TOKEN }}'
          GIT_AUTHOR_NAME: sdk-release
          GIT_AUTHOR_EMAIL: 41898282+github-actions[bot]@users.noreply.github.com
          GIT_COMMITTER_NAME: sdk-release
          GIT_COMMITTER_EMAIL: 41898282+github-actions[bot]@users.noreply.github.com
```

No history is fetched: the baseline is the last release's own snapshot,
and only the fallback for older releases fetches one commit. The publish
job installs the matching CLI and each channel's uploader (`npm`, `git`,
`cargo`); it does not rebuild the SDK artifacts. A reusable form of these jobs belongs in
`crucible-actions`.

**The Weather workflow migration remains a separate step.**
Its tests are ported, the Weather workflow
(`.github/workflows/sdk-release.yml`) runs `crucible sdk`, and the tool,
`tools/sdk-releases/weather.json` and their references in
`docs/sdk-releases.md`,
`docs/build-outputs.md` and `docs/clients.md` go. It is repository
tooling, so it needs no deprecation period. Its stale Rust target is a
separate small fix.

## 6. Migration

### Pigeon (phase 1)

| Today | After |
|---|---|
| `codegen.sh`: installs the CLI per revision, freezes the model to `generated/model`, runs two `crucible generate` lines | `crucible sdk generate`, with the CLI at the revision `Cargo.lock` pins |
| `tools/package_sdks.py` | deleted: description, repository, `publish = false` and `publishConfig` are SDK file keys; the README and crate docs are `readme`; `contractHash` and `sdk-release.json` give way to `crucible.json` |
| `sdk/rust/tests/wire.rs` and its dev-dependencies, copied into the crate | a `sdk/rust-tests` consumer crate with its own lock, run by `crucible sdk build` against the release's sources |
| `tools/publish_rust_sdk.py`, `tools/test_sdk_release.py` | deleted: the git channel. Their refusals (a public manifest, a re-tag, a missing tested artifact, a dirty tree) are `private`, the channel's rules and `build` |
| `deploy.yml` `codegen` and `build-rust-sdk` jobs, and `deploy` building the TypeScript `dist/` | one `sdk` job, as in section 5 |
| `publish-sdk` (registry probe, tarball hash, `npm version`, conflict grep) and `publish-rust-sdk` | one `sdk-publish` job after `deploy` |
| `docs/SDK.md` | distribution and consumer notes only |

`publish-cdk` is unchanged: the CDK package is handwritten.

**Existing releases are imported, not restarted.** The plan reads
Pigeon's versions from npm's `@operation-pigeon/sdk` and the `v0.x.y` tags
of `mailpigeon-rs`. Neither has a schema-2 `contentDigest` (the TypeScript
releases carry a schema-1 `crucible.json` and a `contractHash`, the Rust
tags `sdk-release.json`), so the first `crucible sdk` release of each
counts as changed and takes the next patch: `0.2.2` for Rust, whose
`v0.2.1` is already above its floor `0.2.0`. The Rust channel adopts its old
layout once, with
`adopt = ["tests", "docs", "Cargo.lock", "sdk-release.json", ".gitignore"]`;
the package writes `Cargo.toml`, `README.md`, `src` and `.rustfmt.toml`
itself. The `sdk/rust-tests` consumer's `Cargo.lock` is committed with it:
`--locked` runs against it, and `lockfiles` names it so a release can
reconcile the SDK's own entry.

### Leyline (phase 3)

Leyline follows Pigeon's pattern. Its model is a `.cru` package, so its
`crucible-sdk.toml` names that package and `crucible sdk` compiles it; the
TypeScript endpoint is `{ env = "LEYLINE_SDK_ENDPOINT" }`, set from
`infra/deployment.json`; and the first release needs `--bump`, with no
earlier snapshot and no source to recompile.

### The service template (phase 3)

The SDK declarations move from `model/build.rs` into a root
`crucible-sdk.toml` (`[sdk.rust]` and `[sdk.java]`, with their `out`).
`build.rs` calls `model.sdks("../crucible-sdk.toml")`, and the
`.version("0.1.0")` lines go. The `client/` and `examples/kotlin`
consumers become the SDKs' `test` commands, and `sdk.yml` adds
`crucible sdk plan`. The template names no channel, so it builds, tests,
and publishes nothing. Its README gains a short *Releasing SDKs* section
pointing here.

## Phases

1. **Pigeon's slice, enough to delete its scripts.** *Phase 1a (built):* the SDK file,
   resolver, `crucible sdk config|generate` and the `Cargo.lock` revision
   check; Rust and TypeScript metadata, `crucible.json` schema 2 and
   `crucible-model.json`, and the change log seeded with entry `0`.
   *Phase 1b (built):* `plan|build|verify|publish` for npm (GitHub Packages included) and git
   channels, with consumer tests against the release, lockfile
   reconciliation, the release record and resumable publishing; Pigeon's
   version rule (patch, floor, `--bump`, `--first-release`); imported
   releases and git adoption. Pigeon migrates.
2. **Evidence:** baselines from the last release's snapshot, with the
   source-commit fallback; the always-on model check; change-log entries
   from 0.6.0; configuration signals; `cargo-semver-checks` for Rust.
3. **More channels and languages:** Python and PyPI *(built)*, the Cargo
   registry channel *(built)*, npm and crates.io trusted publishing *(built)*,
   migration off `tools/sdk_release.py`, the other languages' metadata, and
   `model.sdks`. Leyline and the template migrate.
4. **Later:** Maven, NuGet, pub.dev, RubyGems, CRAN, C and C++ archives;
   `--prerelease rc` (`-rc.N`, `rcN` for Python, never a baseline, npm's
   `next` dist-tag); `--version <name>=<x.y.z> --reason`; `build` and
   `publish` command arrays for other channels;
   per-release SDK lines.

## Out of scope

- Signing and attestations beyond a registry's own OIDC publishing.
  `release.json` records SHA-256 digests that signing can build on.
- Changelogs. Each release records its reasons, and upgrade guides
  (phase 5d) cover breaking changes.
- CDK, Terraform and service-CLI packages.
- Registering namespaces, creating channel repositories, and provisioning
  tokens.

## Decisions

1. **SDKs are declared in the service's `crucible-sdk.toml`,** which names
   its model; one resolver reads it, and builders may not reconfigure a
   declared SDK. `crucible sdk` runs only at the Crucible revision the
   service's `Cargo.lock` pins.
2. **Common metadata is generic; coordinates are per language;** no
   general escape hatch, which could override the version, provenance or
   `private`.
3. **A package holds only generated files** and its README and license.
   Tests live in the service's consumers and run against the release.
4. **A version is the highest of** the last release raised by the change,
   the floor and `--bump`. Phase 1 calls every change a patch; evidence
   (including per-language change entries ordered by `id`) only raises
   it. A `.cru` service's `version` change is a major.
5. **The baseline is the snapshot the last release carries,** never a
   recompile; older releases fall back to their source commit, fetched
   alone, or `--bump`.
6. **The channel says what is published; `plan.json` says what was
   planned.** No SDK lock is committed; publishing checks for the same
   bytes first and stops if the channel moved.
7. **A README- or license-only change releases a patch,** since
   "unchanged" means identical bytes.
8. **`crucible sdk` replaces `tools/sdk_release.py`** and service release
   scripts, with git tags as a first-class channel.

## Appendix: the other ecosystems

| Ecosystem | description / URLs | license | authors | readme | keywords | private, channel |
|---|---|---|---|---|---|---|
| Go | none (module) | `LICENSE` | none | `README.md` | none | git channel only |
| Java, Kotlin | POM `name`, `description`, `url`, `scm` | `licenses` | `developers` | `README.md` | none | `publishing.repositories` |
| C# | `Description`, `RepositoryUrl`, `PackageProjectUrl` | `PackageLicenseExpression` / `PackageLicenseFile` | `Authors` | `PackageReadmeFile` | `PackageTags` | `IsPackable=false` when unpublishable |
| Swift | none (`Package.swift`) | `LICENSE` | none | `README.md` | none | git channel only |
| Dart | `pubspec.yaml` `description`, `repository`, `homepage` | `LICENSE` | none | `README.md` | `topics` | `publish_to` |
| PHP | `composer.json` `description`, `homepage`, `support.source` | `license` | `authors` | `README.md` | `keywords` | git channel (Composer reads tags) |
| Ruby | gemspec `summary`, `homepage`, `metadata` URIs | `licenses` | `authors`, `email` | `README.md`, added to `spec.files` with `LICENSE` | none | `metadata["allowed_push_host"]` |
| C, C++ | CMake `project(DESCRIPTION HOMEPAGE_URL)` | installed `LICENSE` | none | installed `README.md` | none | git or archive channel |
| R | `DESCRIPTION` `Title`, `Description`, `URL`, `BugReports` | `License` | `Authors@R` (first is `cre`) | `README.md` | none | `Repository` |

A field an ecosystem has no place for is not invented: Go and Swift get
the README and license files and nothing else. R requires a maintainer
email: an R SDK without `authors` keeps today's placeholder, and
`crucible sdk build` refuses to release it.

**Go major versions.** The Go generator takes `module_path` verbatim, so
an SDK file gives the base path without `/vN`. For a release whose major
is 2 or more, `crucible sdk` appends `/vN` before calling the generator.
