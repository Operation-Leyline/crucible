# Releasing Crucible

Crucible versions are released manually as GitHub tags (`vX.Y.Z`) and releases.
The framework and generators
share `[workspace.package].version`. Starting with 0.10.0, 36 library crates
also publish to crates.io. GitHub Releases distribute the CLI and LSP binaries.
The crates.io packages named `crucible` and `crucible-cli` belong to other projects.

Every release has an entry in the [CHANGELOG](../CHANGELOG.md). Upgrading
consumers start at [Migrating between releases](migrating.md).

## Stability policy for 0.x

Crucible is `0.x`: the minor number plays the role of a major version.

| Release | May change the stable surface? |
|---|---|
| Patch (`0.4.0` → `0.4.1`) | Never. Bug fixes, additive API, diagnostics for input that was already invalid, regenerated output that keeps the same API. |
| Minor (`0.4.x` → `0.5.0`) | Yes, but only with a CHANGELOG **Migration** entry that says what to change, and a `#[deprecated]` shim for the old item kept for one minor release (removed no earlier than the next minor). An unshimmable change, such as a new exhaustive enum variant, must name the affected item and the required source change explicitly. |

The **stable surface** is what a service or client author writes against:

- the public API of `crucible-api`, `crucible-server-runtime-rust`, `crucible-wire`,
  `crucible-client-runtime-rust`, `crucible-auth` and `crucible-build`;
- the Rust API that generated server and client bindings expose (type, trait
  and method names and signatures; not the bodies);
- the `crucible new` starter and the `crucible` CLI's documented commands;
- the documented `.cru` language, and the
  documented behavior of the framework (phase order, error shapes, wire
  semantics).

Exempt from the policy, and free to change in any release:

- everything under a `__generated` or `__private` module or path: these are
  `pub` only so generated code and macros can reach them;
- the per-language generator `Options` structs (`crucible-codegen-*`), which
  follow their target ecosystem's conventions and change with the generator;
- generated text itself (golden files, formatting, private names), as long as
  the stable Rust API above is preserved;
- crates not listed above (`crucible-ir`'s IR, `crucible-codegen*`
  internals, `crucible-policy`) and anything documented as experimental.

A change that moves the stable surface needs, in the same PR: the `#[deprecated(since = "…", note = "use … instead")]`
shim, a CHANGELOG entry under *Deprecated* (and *Migration* when consumers must
act), and a section in [docs/migrating.md](migrating.md). The shim is removed
in the following minor release, with a *Removed* entry. Removing a public item
without a shim is allowed only in a minor release whose Migration entry names
it, and should be the exception. The same exception applies when no shim can
preserve source compatibility, such as adding variants to an exhaustive enum:
ship only in a minor release and name each affected enum and migration.

The runtime side of this policy (what service authors may rely on, the hidden
`__generated` boundary and the `check_abi!` version gate) is specified in
[Rust runtime stability](stability.md), and each upgrade is walked through in
[Migrating between releases](migrating.md).

## What qualifies a change

PRs keep all Rust generator unit/golden tests, formatting, lint, and tooling
tests. Framework/server changes also run TypeScript and the real HTTP harness.
Shared model changes add Python and Go as representative native consumers.
Changes to an individual generator run its affected Linux consumer, using one
runtime version. Main pushes keep Rust and HTTP integration checks.

### Consumer compatibility

The `consumers` job builds three things the way a downstream service does, one
OS, one shared Cargo cache (`tools/test-consumers.py`):

1. the starter produced by `crucible new`, built against this checkout;
2. `e2e/weather-service` (model, service, Rust client and their HTTP tests);
3. a Leyline-shaped fixture (`tests/consumers/leyline`): a separate model crate;
   `AuthenticatorChain` from `crucible-auth`; a custom async
   `Middleware` and `OperationAwareMiddleware`; an `Interceptor`; a modelled
   `ValidationException` with typed reasons; `host::lambda_event`; and a
   generated Rust SDK package built by a separate crate.

It exists to fail on a change that compiles inside this workspace but breaks
what real services use. The CI planner selects it on PRs that touch
`crates/crucible-build`, `crates/crucible-server-runtime-rust`,
`crates/crucible-wire`, `crates/crucible-codegen-rust`, `crates/crucible-auth`,
`crates/crucible-client-runtime-rust` or `crates/crucible-api`, or
`crates/crucible-revision` and `crates/crucible-codegen-cli` (which decide how a
`crucible-build` built from a packaged crate pins its runtimes; the job also builds a
model producer against the packaged crates), and always when the manual release qualifies a commit. When a
change breaks the fixture, fix the fixture only if the break is allowed by the
policy above and has a Migration entry; otherwise fix the change.

The manual release runs every language, supported runtime version, Windows,
Apple/native targets, and the Android emulator. A weekly scheduled run
(Mondays, 05:17 UTC) builds and tests every language on Linux, so a break in a
language no push run selected (pushes run what changed since the last green
run on main) is normally caught by the next weekly run rather
than at release (GitHub may delay or skip a scheduled run under load).
Windows, Apple and Android failures are still found only by the manual run and
can block a release after PRs have merged.
A failed qualification never publishes a version tag or release.

## Preparing a version

Start with a clean, current main checkout. Choose a stable version greater than
the current workspace version; for example, from `0.2.0` to `0.2.1`.

First give the version a [CHANGELOG](../CHANGELOG.md) entry: a
`## [0.2.1] - YYYY-MM-DD` heading with the Keep-a-Changelog groups that apply
(*Added*, *Changed*, *Deprecated*, *Removed*, *Migration*). Per the stability
policy, a minor release that moves the stable surface must have a *Migration*
entry, and a patch release must not. `prepare` and `check` refuse a version
without an entry, so a release cannot be tagged without notes.

```sh
git switch -c claude/release-0.2.1
python tools/crucible_release.py prepare 0.2.1 > prepared.txt
git add --pathspec-from-file=prepared.txt
git diff --cached --stat
git diff --cached
python tools/crucible_release.py check 0.2.1
```

The preparation helper updates the workspace version, the exact internal
requirements in member manifests, every lockfile that pins workspace crates
(the core, e2e and Leyline locks and each standalone consumer under
`tests/consumers/`), the tag in the install snippets of the docs listed in
`VERSIONED_DOCS` (the `crucible-api` README, `docs/explorer.md`,
`docs/framework.md` and `docs/json-schema.md`) and in the installer URLs and `--tag` commands of `COMMAND_DOCS` (`README.md`
and `docs/quickstart.md`). It prints each file it changed, one per line, and nothing
else on standard output, so that list is the set to stage and review; do not
keep a separate list by hand. Staging it first lets `git diff --cached` show
exactly those files (`git diff` has no `--pathspec-from-file`), and reading the
list as a pathspec file keeps any path with spaces whole. It
preserves registry dependency versions and example-service package versions.
It does not update checked-in generator golden files. Generated package
metadata and ABI checks for generated Rust code also record the Crucible
version: refresh those goldens before
committing a version bump, and review the diff to confirm that only intended
output changed. Build dependencies and runtimes must use the same version;
generated Rust rejects skew at compile time. See [runtime stability](stability.md):

```sh
CRUCIBLE_BLESS=1 cargo test --locked
git diff -- crates
```

`prepare` already moves the pinned install snippets and commands in those
files, and `check` refuses a stale one. A new doc that pins a Crucible release
belongs in one of those lists; this search should find nothing outside them
except history in the migration guide:

```sh
PREVIOUS=0.2.0   # the version being replaced
git grep -n -F -e "v$PREVIOUS" -- docs crates/*/README.md README.md
```

Commit the version bump and reviewed golden changes together, then open a PR:

```sh
git add CHANGELOG.md crates/*/tests/golden
git diff --cached --name-only   # prepared.txt's files, CHANGELOG.md and goldens
rm prepared.txt
git commit -m "chore: prepare Crucible 0.2.1"
git push -u origin claude/release-0.2.1
gh pr create --base main --title "Release Crucible 0.2.1" --body "Bump the shared workspace version, lock entries, and generator provenance metadata to 0.2.1."
```

Review and merge the PR through the normal process before starting publication.

### Checklist: stable-surface diff

Nothing automated compares the public API with the previous tag: a
`cargo public-api` diff needs a nightly toolchain for rustdoc JSON, a pinned
tool install and an allowlist for the exempt `__generated`/`__private` paths,
and it cannot tell a `#[deprecated]` shim from a removal without parsing
attributes, which is more upkeep than a PR gate justifies. Until that is
cheap, do this by hand when preparing a minor release (and skim it for a
patch, which must show no removals):

```sh
rustup toolchain install nightly --profile minimal
cargo install cargo-public-api --locked
for crate in crucible-api crucible-server-runtime-rust crucible-wire crucible-client-runtime-rust crucible-auth crucible-build; do
  cargo public-api --package "$crate" diff v0.4.0..HEAD
done
```

Replace `v0.4.0` with the previous tag, and leave out a crate that did not exist
at that tag (`crucible-api` for the 0.9.0 diff): it has nothing to compare. If you compare two checkouts instead
(a worktree at the previous tag, `cargo public-api --package <crate>` in
each, then `diff`), give each worktree its own `CARGO_TARGET_DIR`: two
worktrees sharing one reuse each other's stale build output and report
false compile errors. Every *removed* or *changed* line must
be exempt (`__generated`, `__private`), carry a `#[deprecated]` shim from the
previous release, or appear under *Migration* in the CHANGELOG. Record the
result in the release PR.

**Generator change entries.** A PR that changes a generated SDK's public
output or its runtime's public API (a bundled runtime's, or
`crucible-client-runtime-rust`'s, which every Rust SDK re-exports, and
minimum toolchain versions) adds an entry to
`crates/crucible-codegen-common/sdk-changes.toml`: the next `id`, the languages
whose SDKs it moves, its kind (`breaking`, `additive` or `patch`) and a
summary. Generated packages record the highest `id` in `crucible.json`, and
SDK releases count the entries in between ([SDK packaging](sdk-packaging.md#evidence-for-the-kind-phase-2)).
Changes confined to Rust server bindings are recorded in the changelog.
Check that every such PR since the previous tag has one.
Reference-only changes (Markdown, HTML, `describe.json`, or reference samples
in `sdks.json`) go in the changelog. The SDK counter tracks changes to
language packages and runtimes that affect SDK releases.

## Publishing the merged version

Run **Release Crucible** from the GitHub Actions page, select `main`, and enter
the merged version. The equivalent CLI command is:

```sh
gh workflow run release.yml --ref main -f version=0.2.1
gh run list --workflow release.yml --limit 1
```

Preflight rejects other branches, a mismatched manifest/lockfile version, a
version without a CHANGELOG entry, and an existing tag. The full matrix tests
the exact commit selected when the run starts, including the `consumers` job
(see [Consumer compatibility](#consumer-compatibility)); the `ci` aggregate and
the publish job both require it, so a tag is never created for a commit whose
starter, example service or Leyline-shaped fixture fails to build. After it passes, publication creates that commit's tag atomically and
adds a GitHub release with generated notes, source archives, the CLI archives
with their installers and checksums, the LSP binaries and the starter. Later merges
do not change the selected commit. A run starting or completing qualification
does not prove publication; check the publish job and GitHub release.

If creating the GitHub release fails after its tag was created, inspect the
tag's commit and the successful qualification before completing the existing
release manually. Do not move or reuse a published version tag.

### Publishing library crates

From a clean checkout of the qualified release tag, validate the package
metadata and preview the plan:

```sh
python3 tools/check_publish_metadata.py
python3 tools/publish_crates.py --dry-run
```

The dry run checks each Cargo package file list. The publish helper uploads
one crate at a time in dependency order, starting with `crucible-wire` and
`crucible-client-runtime-rust`. Use Cargo's configured crates.io credential
provider or set `CARGO_REGISTRY_TOKEN` in the environment before publishing:

```sh
python3 tools/publish_crates.py --skip-published --wait-on-rate-limit
```

The same command resumes an interrupted run by checking each exact version
in the crates.io sparse index. The initial new-crate quota allows a burst of
five crates and refills one slot every ten minutes. With
`--wait-on-rate-limit`, the helper waits after an HTTP 429 and stops on other
errors. To publish only the Rust SDK runtimes first, add
`--only crucible-wire,crucible-client-runtime-rust`. Any dependencies outside
an `--only` selection must already be available on crates.io.
