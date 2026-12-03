# Service API reference documentation

Crucible generates a service API reference directly from the audience-projected
IR. Each operation has request syntax, parameters, body members, response
syntax, modeled errors, pagination, idempotency, and examples. Resource lifecycle
tables and data-type pages connect those operation pages.

The output is Markdown in mdBook layout, a versioned `describe.json` contract,
a static single-page HTML reference that renders that contract in a browser,
and an `llms.txt` index of the Markdown pages for agents. It retains information that an OpenAPI conversion cannot carry,
including resources, pagination, idempotency tokens, retryable errors, and all
documentation notes. The Markdown and HTML renderers, and the in-service Explorer, read the same
description data.

Streaming operation pages link to the item type and show JSON over Server-Sent
Events (SSE). They document ordinary HTTP failures while opening and typed
failures after opening. See [Response streams](streaming.md#wire-contract).

## Generating a reference

From a checkout, generate the Weather reference from a package directory:

```sh
cargo run -p crucible-cli -- generate docs tests/models/service-docs-weather --out generated/weather-docs
```

Select a service with `--service example.weather#Weather`.

The default audience is `external`. Internal output includes internal operations,
resources, types, members, and enum values with an **Internal** badge:

```sh
cargo run -p crucible-cli -- generate docs tests/models/service-docs-weather --out generated/internal-reference --audience internal
```

External projection happens in `crucible-ir`, before rendering. It also
projects nested example values, and diagnoses an example that uses a removed
internal union arm or enum value. It preserves service-level errors even when
the projected service has no operations.

Enable the `docs` feature on your pinned `crucible-build` dependency to generate
and publish a named build artifact:

```rust,ignore
fn main() {
    let model = crucible_build::model("model");
    model.docs("reference")
        .generate_into("generated/reference");
    model.docs("internal-reference")
        .audience(crucible_build::Audience::Internal)
        .generate();
}
```

To document the service's SDKs beside the reference, pass its
`crucible-sdk.toml`: `model.docs("reference").sdks("../crucible-sdk.toml")`,
or `--sdks` on `crucible generate docs`:

```sh
crucible generate docs model --out generated/reference --sdks crucible-sdk.toml
```

`--openapi` also writes `openapi.json` beside `describe.json`: the same
API, for the same audience, as an OpenAPI 3.1 document
([openapi.md](openapi.md)), for a site to offer as a download to tools
that read one. `--endpoint <url>` is the server URL it names. With
`--all-releases` each release's directory holds that release's document.

Name the SDK releases the reference ships with, so its install steps pin
them: `--sdk-version ts=1.4.0 --sdk-version rust=0.2.3`. The output then
also holds `sdks.json`, the [`crucible.sdks/1`](#the-cruciblesdks1-contract)
document. Its SDK file must declare this model, and the build needs the
`crucible-build` feature of each SDK's language. `crucible sdk describe`
prints the same document without a reference.

A versioned service's reference documents its current release.
`--api-version v1` (`crucible_build::model(..).api_version("v1")` in a
build) documents an older supported release instead, and `--all-releases`
(`DocsOutput::all_releases()`) every supported release in one output
([Every release's reference](#every-releases-reference)).

A large API's `describe.json` repeats each type's JSON Schema in every
operation that reaches it. `.schemas(crucible_build::Schemas::Shared)`, or
`--schemas shared`, writes each definition once; `Schemas::Omit`
(`--schemas omit`) leaves the operation schemas out. `Inline`, the
default, is the original form; every mode is `crucible.describe/1`
([Operation schemas](#operation-schemas)).

`ModelPackage::docs` offers the same methods after explicit compilation.
`generate` publishes under `OUT_DIR`; `generate_into` also exports relative to
the Cargo producer's manifest. Fallible `try_generate` and `try_generate_into`
return diagnostics. Shared output ownership preserves consumer-owned files,
removes stale generated pages, and leaves unchanged exports' timestamps intact.
Diagnostics are collected before publication, so rejected generation preserves
the previous reference. See [named outputs](build-outputs.md).

## Output layout

```text
index.html
explorer.js
explorer.css
describe.json
describe.js
changes.json
llms.txt
llms-full.txt
sdks.json           (with an SDK file)
openapi.json        (with --openapi)
book.toml
src/
  SUMMARY.md
  index.md
  operations/API_GetCity.md
  shapes/CitySummary.md
  releases.md       (a chain of more than one release)
  releases/v2.md
  upgrade/v1_to_v2.md
```

`SUMMARY.md` groups operations by resource, with a separate group for service
operations, in the description's [`navigation`](#navigation-and-summaries)
order: a child resource is nested under its parent, and a resource's
lifecycle operations come before its others. An operation bound to several
resources appears in each group and has one page. The overview lists protocol identity, authentication, service
errors, resource lifecycle slots, and operations. Data-type pages include
structures, unions, enums, constrained scalars, and collections. A service
whose chain has more than its current release also has `releases.md`, its
supported releases, and a changelog page per release under `releases/`: its
migration's documentation, its sunset, the operations it retired, and each
change with what a client of the release before it sees instead. Operation
and data-type pages say "Added in" and "Changed in", linked to those pages,
and member, value and error tables carry the same dates
([Release history](#release-history)). A release name may be any visible
ASCII, so its page's file escapes it: letters, digits, `.`, `-` and `+`
stay, any other byte is `_` and two hex digits (`v/2` is `v_2F2.md`), and
a leading or trailing `.` or a Windows device name (`con`) has its first
character escaped too. Two release pages that would share a file where
case folds are refused (`docs.filename`) before any file is written.

Each operation page is complete on its own, so a reader that fetches one
page can call the operation: its method and URI, the headers every request
sends (the fixed `Content-Type`, `Authorization: Bearer {token}` for each
bearer scheme, `Crucible-Version` with the release the reference
documents), the modelled parameters and body, the response, the errors with the code each carries
in `X-Crucible-Error` and the body, idempotency, pagination, and the
model's examples or, without any, the generated sample.

With mdBook installed, `mdbook build generated/weather-docs` renders the
Markdown. Crucible does not launch mdBook or serve the HTML reference.

## Operation intent

Operations can explain their purpose with the conventional
[`Use when` and `Don't use when` doc-comment sections](idl/reference.md#operation-intent).
The complete original documentation appears once at the top of each Markdown
and static HTML operation page, and in `llms-full.txt`. Native SDK method
documentation keeps the same sections through its existing Markdown rendering.

`crucible.describe/1` adds an optional operation `intent` object, omitted when
neither section has content. Its `useWhen` and `dontUseWhen` fields each hold the
usual `{markdown, html, text}` documentation object, or `null` when that section
is absent. `documentation` still contains the full original comment, so existing
consumers continue to render it unchanged. New consumers can show structured
intent without reparsing Markdown. Extraction happens during lowering; every
output reads the same IR metadata. Frozen releases retain their intent, while
older releases without the field load with no intent.

## Every release's reference

`generate docs --api-version v1` documents an older supported release
from its line (decision 79 in [idl/decisions.md](idl/decisions.md);
[api-versions-clients.md](api-versions-clients.md#a-reference-for-each-release)):
v1's operations, types and routes, what was added since and reaches v1,
and `Crucible-Version: v1` on every request it shows. A definition undo
restored for the release (a reshaped structure, a removed operation and
its own shapes, a retyped member) carries the documentation its release
was frozen with; everything else, a member renamed since included,
carries the current documentation. Each element is dated where it comes
from ([Release history](#release-history)).

Every page of an older release's reference says so under its title, in
the Markdown pages, the static reference and `llms.txt`: the release it
documents, the sunset its migration declares, if any, and a link to the
current release's reference. The link is relative: `../<current>/index.html`
from the reference's root (`../<current>/llms.txt` from `llms.txt`), where
`<current>` is the current release's directory below, so it holds where the
references are served side by side, as `--all-releases` writes them. The
release names and the date are model text, escaped as everywhere else.

`--all-releases` (`DocsOutput::all_releases()` in a build,
`crucible_codegen::docs_releases` or
`crucible_codegen_docs::generate_releases`) writes every supported
release's reference into one output, so a documentation site can serve
them side by side and switch between them:

```text
index.html      every release, oldest first, each linked; no script
llms.txt        each release's llms.txt, for agents
v1/             release v1's reference: what --api-version v1 writes
v2/
v3/
v4/             the current release's reference
```

Each directory holds exactly what `--api-version <release>` writes for its
release, with `--sdks` its own `sdks.json` describing that release's SDKs,
so each reference is self-contained: its relative links, `describe.json`
and `llms.txt` work wherever the directory is served. A release's directory
is named as its changelog page's file is (`release_directory`): letters,
digits, `.`, `-` and `+` stay, any other byte is `_` and two hex digits, and
a leading or trailing `.` or a Windows device name has its first character
escaped too. A version switcher reads the releases from any reference's
`versions.releases` and links `../<directory>/`; the static reference
computes the same names (`CrucibleExplorer.releaseDirectory`). Releases
whose directories would share a name where case folds are refused
(`docs.filename`), before anything is written, and so is a release whose
directory would be one of the root's files (`index.html`, `llms.txt`) or a
directory the output writer refuses (`dist`, `target`), in any case. `--all-releases` takes no
`--api-version`: it selects every release, from the current model, as a
build does from a package that `api_version` made a line. The upgrade
guides are in the current release's directory alone, and every older
release's pages link them there ([Upgrade guides](#upgrade-guides)).

## Markdown for agents

An agent reads Markdown it can fetch by URL far more reliably than a
single-page HTML reference, and fetches `.md` URLs rather than negotiating
an `Accept` header. The output's root therefore holds, beside `index.html`:

- `llms.txt`, following the [llms.txt](https://llmstxt.org/) convention:
  an H1 with the service's title, a blockquote with the first sentence of
  its documentation, a paragraph on what every request sends, then
  sections of links, each with a one-line description: `Overview` (the
  service overview, the permissions page and the roles page), `Operations`
  (method, URI and first sentence of each, then which roles grant it for
  a service with roles), `Data types` (kind, an error's status, and
  first sentence), `Releases` (a chain of more than one release), and
  `Optional` (`llms-full.txt`, `describe.json`, `changes.json`).
  Operations and types are in shape-id order, and internal and deprecated
  items say so. An older release's `llms.txt` says which release it
  documents, its sunset and where the current release's `llms.txt` is.
  An agent loads this file as written, so model text in it
  (the title, a summary, a sender's name) is inert: `<`, `>` and `&` are
  character references and every other ASCII punctuation character is
  backslash-escaped, so it opens no link, tag, comment or code span;
  a method and URI and a header name are code spans. A summary is the
  documentation's first sentence, ending at a period before a capital
  letter, so "Payments Inc. reports" stays whole.
- `llms-full.txt`: every page `llms.txt` links, in its order. Each starts at
  a boundary comment, `<!-- === src/index.md === -->`, whose run of `=` is
  longer than any run in the pages, so no page's text (a code block, an
  example value) can pose as one. Each page's relative links are rebased
  onto the root, where the file sits, so they resolve from it.

Every page's Markdown has one stable path, the file under `src/`, and
`llms.txt` links those paths relative to the root. Serve the output
directory as it is generated and each page's Markdown is at a stable URL
beside the HTML: no copy is made. The mapping from the static reference's
routes is fixed:

| Static reference | Markdown |
|---|---|
| `index.html` (overview) | `src/index.md` |
| `#/op/<id>` | `src/operations/API_<Name>.md` |
| `#/shape/<id>` | `src/shapes/<Name>.md` |
| `#/release/<name>` | `src/releases/<escaped name>.md` |
| mdBook's `<page>.html` | `src/<page>.md` |

A site that publishes mdBook's `book/` output alone, without `src/`,
publishes `src/` beside it, or rewrites `llms.txt`'s `src/` prefix to where
it puts the pages.

## Upgrade guides

An upgrade guide says what a client moving from one release to a newer
one meets, in the model's terms (decision 57a in
[idl/decisions.md](idl/decisions.md);
[api-versions-clients.md](api-versions-clients.md#5d-upgrade-guides)):

```sh
crucible upgrade-guide model --from v1 --to v3 --out upgrade-v1-to-v3.md
```

`--to` defaults to the current release, `--audience` to `external`, and
without `--out` the guide is printed. It starts with the sunsets of the
releases from the older to the newer. Then each migration between them is
a section, oldest first: its documentation, each change with its step's
documentation and what a client of the release before it sees instead (a
member's older name, the default an omitted member gets, the value or
error older clients receive, the older route or definition), each
`behavior` change, and the operations it retired. Last comes *New
since*: the operations, data types, members and enum values added after
the older release, up to the newer. An addition reaches older releases
too, so an entry also names any release from the older to the newer that
cannot see it ([Release history](#release-history)'s `missing`). The input
and output of an operation added, and the members a new type had when it
was added, come with it (a member it gained later is listed); what a change introduces (an added value or error, a reshape's new
member) is in its section. An element is dated by when the audience's view
first has it, so one an older release had under another name, or as
internal API, is listed too.

The guide is rendered from the `versions` block and the elements'
`history`, the data the release pages and `changes.json` carry, so they
cannot disagree; an external guide names no internal step or element. A
release outside the chain, or a `--from` that is not older than `--to`, is
refused, naming the supported releases. On its own a guide links none of
the reference's pages: a doc link, a link to a page and any other link but
the documentation's web and mail addresses are their text, and so is an
image's alternative text, but for a web image. Model text is
escaped as on the release pages, and documentation is the description's
sanitized HTML.

A reference whose chain has more than its current release carries the
same guides as pages, `src/upgrade/<from>_to_<to>.md`, from each release to
the next and to the current one: each release name escaped as its page's
file is, listed under the release it starts from in `SUMMARY.md`, linked
from that release's page (*Upgrading*) and from `llms.txt`, with their
links and doc links to the reference's pages. A release's own reference
(`--api-version`) carries no guides: its view of the model leaves out what
its release cannot see, so its guides would differ from the current
reference's. It links the current reference's guides instead, beside it
where the references of every release sit side by side: `llms.txt`, read as
Markdown, links each guide's source, `../<current>/src/upgrade/<from>_to_<to>.md`
from its root, and a release page links the page mdBook builds from it,
`<current>/book/upgrade/<from>_to_<to>.html`, from the release page's
directory (`../../../` from `src/releases/`). mdBook builds
`src/<page>.md` into `book/<page>.html` at the same depth and rewrites a
relative `.md` link to `.html`, so a link to the other reference's source
would name a `src/` page no build writes; the built page's link resolves
from `src/` and `book/` alike, as the notice's `../<current>/index.html`
does. Served without `mdbook build`, those release-page links name pages
that do not exist; `llms.txt`'s still resolve.
`crucible_codegen_docs::upgrade_guide` is the library form, and refuses a
release's line. A release name whose escaped form passes 120 bytes is cut
to 103, followed by `~` and its 64-bit FNV-1a hash in 16 hex digits, in
its release page's file and its directory too (and in
`CrucibleExplorer.releaseDirectory`), so no file name passes 255 bytes. Per-language symbol
names are not in the guide yet.

## Static HTML reference

Open `index.html` in a browser, from `file://` or any static host. It shows a
sidebar of resources and operations with search, the service overview, operation
pages (request in protocol form, parameter and body tables, response, errors,
pagination, idempotency, examples with copy buttons, or for an operation
without examples its generated sample, labelled as generated), data-type pages, and
internal/deprecated/unstable badges, "Added in" and "Changed in" badges
linked to a page per release (`#/release/v2`) that lists its changes. Light and dark themes follow
`prefers-color-scheme`; an older release's reference shows the notice
[above](#every-releases-reference) on every page; every page has a hash
address such as
`#/op/example.weather%23GetCity/errors`, and the sidebar, search (`/` focuses
it), and copy buttons work from the keyboard.

`explorer.js` and `explorer.css` are identical for every service: a fixed,
hand-written renderer (vanilla ES2022, no dependencies, no CDN, no web fonts, no
build step, under 100 KB) beside the service's data. `index.html` contains no
inline script or style, so the page works under
`Content-Security-Policy: script-src 'self'; style-src 'self'`. The renderer
reads `globalThis.CRUCIBLE_DESCRIPTION`, which `describe.js` sets from the same
JSON as `describe.json`, and otherwise fetches `describe.json` beside the page.
Browsers refuse to fetch a sibling file from `file://`, hence the script form.

Documentation HTML in `describe.json` is sanitized at build time and is the only
markup the renderer inserts. Every other model string (names, enum values,
defaults, example bodies, notes, links) is added as text, and only `http(s)` and
`mailto` links become anchors. A doc link's anchor (`data-crucible-ref`, below)
gets the hash route of its target's page: an operation's, a data type's or a
resource's, the overview for the service, a member's or enum value's type, and
for an operation's input or output member the operation's request or response.
An id the description lacks keeps no address. The Markdown pages link the same
targets as relative page links, which mdBook rewrites to `.html`.

### Extending the renderer

The in-service Explorer adds its try-it panel without forking the renderer. Load
a script after `explorer.js` and register a panel:

```js
CrucibleExplorer.registerOperationPanel((operation, container, context) => {
  container.textContent = `Try ${operation.name}`;
});
```

Each panel is called whenever an operation page is drawn, with the description's
operation object, an empty element to fill, and a context with `description`,
`shapes` and `route`. `registerOperationPanel` returns a function that removes
the panel; panels registered after the first render redraw the page. An
exception in a panel is shown in its container and does not affect the page. A
page that wants to start the renderer itself marks its root
`data-crucible-explorer data-manual` and calls
`CrucibleExplorer.start(root, description)`. The pure view functions
(`overviewView`, `operationView`, `shapeView`) return plain node objects, which
is how `tests/site/` checks them under Node.

## Supported wire rendering and diagnostics

The renderer supports Crucible JSON. HTTP member bindings come from the IR.

All supported lowered shape kinds can be described.

| Diagnostic | Meaning | Regression coverage |
|---|---|---|
| `describe.target` | Supplied IR has an unresolved shape target | A modified Weather IR; same collection test |
| `describe.resources` | An operation names a resource the supplied IR does not describe | Weather with its resources cleared; docs `documentation_requires_resource_metadata_and_detects_filename_collisions` |
| `docs.filename` | Page names collide on a case-insensitive filesystem | A modified Weather IR; docs resource-projection/filename test |
| `audience.example_reference` | External projection removes an example's selected union arm or enum value | a `.cru` package with an example naming a removed arm; `examples_using_removed_union_or_enum_values_are_diagnosed` |

Existing lowering and audience diagnostics remain authoritative. No new
construct is accepted by this output.

## The `crucible.describe/1` contract

`describe.json` is a stable, consumer-facing UTF-8 JSON contract. Its root is:

```json
{
  "format": "crucible.describe/1",
  "service": {},
  "resources": {},
  "operations": {},
  "shapes": {},
  "navigation": [],
  "versions": null
}
```

The following tables define version 1's schema. Object maps are keyed by absolute
shape ID unless stated otherwise. References use those IDs, never file
paths. Consumers must reject unknown `format` versions, ignore unknown object
fields, and handle additional protocol/kind strings. Additive fields may join
version 1; incompatible field meanings require a new format version. Nullable
fields are always represented by JSON `null`, not by a string sentinel.

JSON object keys are sorted recursively, including schemas and examples. Shape,
operation, and resource maps are sorted by shape ID. Member arrays preserve
source order; examples and enum values preserve model order. Generation
adds no clocks, build paths, or deployment-specific values.

Every operation, shape, member and enum value carries `history`, and the
root carries `versions`, both described under
[Release history](#release-history).

### Navigation and summaries

`navigation` is the order a reader meets the API in, settled once so that
the Markdown table of contents, the static reference's sidebar and a
documentation site's own pages agree. It is an array of groups:

```json
"navigation": [
  { "resource": "example.shop#Shop", "level": 0, "operations": ["example.shop#GetShop"] },
  { "resource": "example.shop#Item", "level": 1, "operations": ["example.shop#CreateItem", "example.shop#GetItem", "example.shop#ListItems", "example.shop#ArchiveItem"] },
  { "resource": null, "level": 0, "operations": ["example.shop#Ping"] }
]
```

| Field | Type | Value |
|---|---|---|
| `resource` | resource ID or `null` | The group's resource; `null` for the last group, the operations on no resource, which is left out when there are none |
| `level` | integer | How many parents the resource has in the tree: `0` for a root. A site that lists resources flat ignores it |
| `operations` | operation-ID array | The resource's lifecycle in the order a reader uses it (create, put, read, update, delete, list), then its other operations by name, then ID |

Groups walk the resource tree from `service.resourceRoots`, each resource
followed by its children in model order, then any resource no root reaches,
by ID. An operation bound to several resources is in each one's group, once
in each, and every operation is in at least one group. Data types and
releases are not in `navigation`: a renderer lists `shapes` and
`versions.releases` as it sees fit. A description written before the field
existed has none (`null` when read into `Description`); the static reference
then groups resources by ID, each with its operations by ID.

The service, every resource, operation and shape also carries `summary`:
the first sentence of its `documentation.text` on one line, for an index, a
sidebar or a search result. A sentence ends at a period followed by a space
and a capital letter, so "Payments Inc. reports" and "e.g. a city" stay
whole; without one, the summary is the first paragraph. It is empty when
there is no documentation. It is plain text, not Markdown or HTML: escape it
for where it is shown. `llms.txt` uses the same sentence
(`crucible_codegen_common::documentation::summary`).

### Common documentation and notes

Every service, resource, operation, shape, member, enum value, and example has a
`documentation` object with `markdown`, `html`, and `text` strings. Missing prose
becomes empty strings. CommonMark HTML is rendered once at build time with
`pulldown-cmark`; raw HTML is escaped as text, as in the shared native
documentation renderer. Active URL schemes are removed from links and images.
Readers can display `html` without interpreting model Markdown again.

Doc links (`[GetCity]`, `[City.name]`, `[the read call][GetCity]`; see
[the language reference](idl/reference.md) and decision 80 in
[idl/decisions.md](idl/decisions.md)) stay as written in `markdown`. In `html`
each one whose target the description has is an anchor with no address,
carrying the target's absolute ID for the reader to map to its own URL:

```html
<a data-crucible-ref="com.example#CreateApiKey">CreateApiKey</a>
```

The ID names an operation, resource, shape or the service, or a member or enum
value as `shape$member`. An operation's input or output member is its
structure's, and the anchor also names the operation, since operations can
share a structure:

```html
<a data-crucible-ref="com.example#GetCityInput$cityId" data-crucible-operation="com.example#GetCity">GetCity.cityId</a>
```

These attributes are the only markup the generator adds, their values escaped
as attribute text, and the anchor's content is the link's own rendered text.
Only a doc link the comment does not define becomes such an anchor: a link
destination or definition in model text, character references included, stays
an ordinary link. In `text` a doc link is its
text without brackets. A link whose target this audience does not have (internal
API in an external description, or a prelude type) is its text in both, so no
internal ID appears.

Every documented API element has `notes`: `deprecated` is null or an object
with nullable `message` and `since` strings; `since` is a nullable string;
`unstable` is a boolean; `externalDocs` maps link names to URL strings.
`internal` is a boolean badge flag, not an authorization policy.

### Service and resources

| Object | Fields and types |
|---|---|
| `service` | `id`, `name`, `title`, `version`: strings; `internal`: boolean; `documentation`, `notes`: common objects; optional `errorDocsBase`: normalized documentation-base URL string |
| Protocol metadata | `protocol`: protocol string |
| Authentication | `auth`: effective default scheme-ID array; `authSchemes`: scheme ID to lowered authentication configuration |
| Service references | `errors`: service-declared error-ID array; `resourceRoots`: direct resource-ID array |
| Each resource | `id`, `name`: strings; `internal`, `documentation`, `notes`; `identifiers`, `properties`: entry-name to target-ID maps, sorted by name; `resources`: child-ID array; `operations`: sorted unique operation-ID array |
| Resource `lifecycle` | `create`, `put`, `read`, `update`, `delete`, `list`: nullable operation IDs |

An identifier's or property's target ID may name a shape that is not in
`shapes`: a type only the resource names, which no operation reaches, is not
part of the contract (decision 67 in [idl/decisions.md](idl/decisions.md)).

The resource graph is lowered for documentation separately from infrastructure.
It includes lifecycle, identifiers, and property target shapes without requiring
provisioning member bindings or interpreting design-time resource references.

### Error documentation URLs

An error shape's `error` object always carries `reasons`, an array of its
explicitly designated string-enum reasons, or an empty array. `reasonMember`
names the designated model member when present. Each reason carries `name`
(the symbol), `value` (the literal wire value), `documentation`, `notes` and
nullable `docUrl`. With service `errorDocs`, the error object also carries its
code-page `docUrl`. The Markdown error reference links these code and reason pages.

The [language reference](idl/reference.md#error-documentation) defines URL
derivation and validation. This metadata comes from the audience-projected IR:
internal errors, members and enum values do not leak into external descriptions
or SDK URL tables. Changing documentation metadata does not require a migration.

### Operations and bindings

| Field | Type and meaning |
|---|---|
| `id`, `name`, `internal`, `documentation`, `notes` | Identity and common API metadata |
| `resources` | All binding resource IDs, sorted; empty for service operations |
| `protocol`, `method`, `uri`, `status` | Selected wire protocol, method, URI template including literal queries, successful status |
| `protocolHeaders` | Fixed request headers. For streams, includes `Accept: text/event-stream; crucible-stream=1` unless the model binds `Accept`. A modeled content-type header overrides the default request content type |
| `responseProtocolHeaders` | Fixed response headers for the modeled response, resolved in lowering |
| `request`, `response` | Fully resolved binding objects below |
| `input`, `output` | Nullable shape IDs; null means no modeled value/Unit |
| `inputSchema`, `outputSchema` | JSON Schemas for the entire input/output's document value, including bound members: self-contained with `$defs` and local `$ref` references, a `$ref` into the root `schemas`, or absent, by the reference's schema mode ([Operation schemas](#operation-schemas)) |
| `responseMode`, `stream` | Present on streaming operations. `responseMode` is `server-stream`. `stream` gives the `item` shape ID, wire `profile`, SSE `itemEvent`, `completeEvent`, and `errorEvent`, and the modeled `lateErrors` as `{shape, type, status}` entries |
| `errors` | Effective operation and inherited service error-ID array |
| `auth` | Effective authentication scheme IDs |
| `readonly`, `idempotent`, `idempotencyToken` | Retry/idempotency flags and nullable input token member name |
| `pagination` | Null or `{inputToken, outputToken, items, pageSize}`; token strings and nullable item/page-size member paths |
| `examples` | Ordered example objects described below |
| `sample` | A generated example, below: `{generated: true, input, minimalInput, output, fallbacks}` |
| `requirements` | Absent when the operation declares nothing; else `{kind}`: `none` (with `filtered: true` in a client audience when the operation's only clauses are `filters` on internal permissions, so the answer is narrowed though nothing refuses the caller), `internal`, `pending` with `reason` (server audience only), or `list` with `clauses` (`mode`, `permission`, `resourceType`, `tier`, and optional `bindings`, `when`, `documentation`) and `partial: true` when further clauses name internal permissions this audience does not see. A `list` also carries `filtered: true` when the projection removes an internal filter; its requirement sentences retain “Returns only what the caller may see.” without naming the internal permission. A clause's `documentation` is the model's raw Markdown string, not a common documentation object; beside it, `renderedDocumentation` is the same text as a common documentation object (`markdown`, `html`, `text`). `none` and `pending` carry the clause's `///` the same way, as `documentation` and `renderedDocumentation` beside `kind`; each optional field is absent when the model gives none |
| `sender` | Absent unless a third party calls the operation and signs each request (`@sender`, decision 81): `{name, member, header}`, who sends it, the input member that carries the signature and its request header. Such an operation is public; the renderers say who calls it and where the signature travels, and show no `Authorization` or `Crucible-Version` header for it |
| `requirementSentences`, `requirementDocumentation` | Beside `requirements`: what the caller must hold, as Markdown strings and as common documentation objects (`markdown`, `html`, `text`), since they carry model text. The two arrays are index-aligned. An entry may hold several paragraphs (a handler clause's longer documentation follows the sentences as its own entry). For `none`: "Requires no permission.", then "Returns only what the caller may see." when `filtered`, then the `///` as its own entry |
| `grantedBySentences`, `grantedByDocumentation` | Absent for a service without roles. Beside `requirementSentences`: which roles grant what the operation requires ([Roles](#roles)), as Markdown strings and common documentation objects, index-aligned. Present even when every requirement is internal (`requirements.kind` `internal`): they name roles and scopes, never an internal permission |

The JSON Schemas come from `crucible-codegen-common::json_schema`, also used by
OpenAPI and MCP. They describe logical document values rather than an HTTP
envelope; binding descriptions separately determine the wire location. Nullable/required/default
behavior, effective constraints, and documentation notes reuse the shared schema
implementation.

On a streaming operation, `output` and `outputSchema` describe one stream
item. An example or sample's `output` holds `headers` for the opening response,
`item` for the JSON value of one event, and `itemJson` for the same value as
serialized text. Renderers use `itemJson` to preserve numeric precision when
displaying wire examples. Modeled error examples use the ordinary opening
response format.

### Roles

A service that declares roles ([roles.md](roles.md)) adds, additively within
version 1, a role and scope registry to `service` and granted-by data to
each operation's `requirements`. A service without roles has none of these
fields, and its description is unchanged. Every field is read from the
granted-by analysis `crucible_ir::roles` settles on the server contract
(`Operation::granted_by`), so no renderer re-derives which scopes cover
which resources.

| Field | Type and meaning |
|---|---|
| `service.roles` | Array in the service's catalogue order (its `roles [..]` list). Each: `name` (model symbol), `value`, `description` (the model's Markdown, empty when none), `scopes` (scope values, catalogue order), `holders` (values of the service's `principals` enum; empty: any principal), `assignedBy` (role values whose holders alone assign it; empty: whoever may write bindings), `permissions` (`{resourceType, permission}`, what the model grants), optional `byService` (`{resourceType, permission, documentation?}`, what the service decides), `deprecated`, and `internal: true` on an internal role. A client-audience description lists only public roles, scopes, assigners and permissions |
| `service.scopes` | Array in catalogue order. Each: `name` (model symbol), `value`, `description`, `kind` (`service`, `instance` or `every`: on the whole service, one instance of `resource`, or every instance of it under one parent), `resource` (resource ID) and `resourceType` (its authorization name) unless `kind` is `service`, `deprecated`, and `internal: true` on an internal scope |
| `service.customRoles` | `true` when customers may define further roles (`roles [..] custom`); absent otherwise |
| `requirements.clauses[].grantedBy` | `{roles?, byService?, custom?}`: `roles` is `[{role, scopes}]`, the roles whose grants include the clause's permission in catalogue order, each with the scopes whose instances cover the clause's target (for a `filter` clause, any one instance it may return; for a check past a `*` binding, the whole collection); `byService` is `[{role, scopes, documentation?}]`, the roles that grant it as the service decides, with all their scopes and the grant's documentation; `custom: true` when a custom role may grant it (the service has custom roles and the permission is grantable). Values, not symbols |
| `requirements.internalClauses` | Only where this audience does not see every clause (`kind` `internal`, or `partial`): one `{mode, conditional?, grantedBy}` per clause it does not see, in source order, naming roles and scopes and never the permission. `conditional: true` for a clause with a `when` condition |

The root `roles` and `scopes` arrays provide the same catalogues for consumers
that render a role picker or a Roles page. They are absent when there are no
roles. Each role also has `name` (its model symbol) and `allowedOperations`.
Each allowed entry identifies an `operation` and its `resource`, names its
`scopes`, and preserves the clause's `mode`, `conditional` and `byService`
qualifiers. Service-decided grants include `documentation` when supplied.
`assignments` lists `{role, assignedBy}` restrictions that apply when those
roles are assigned; it does not claim the entry bypasses another requirement.
Every entry describes one clause, so a role may appear more than once for an
operation. Scope and role names in entries are wire values.
Entries are sorted by operation ID; scope names resolve against the scope
catalogue. Only operations visible to the audience appear.

The Roles page shows these entries as linked **Allows** lists grouped by
resource. A filter says “returns only what it covers”; service-decided grants
state their condition. Assignment entries retain their `assignedBy`
restriction. When every requirement is internal and each mandatory check
has a visible granted-by answer, its authorization prose uses those answers
alone. A filter answer cannot explain a separate mandatory check. `requirementSentences` and `requirementDocumentation` omit the empty
internal sentence, as do OpenAPI descriptions and SDK comments. With no
visible grantor for a mandatory check, the internal sentence remains.

The Markdown reference shows the granted-by sentences under each
operation's *Authorization* and lists the registries on a `roles.md` page
(in `SUMMARY.md`, linked from the overview and from `llms.txt`, whose
operation lines carry the sentences too); the static reference renders the
same from `describe.json`. OpenAPI carries the registries as
`x-crucible-roles` (`{roles, scopes, custom}`), each clause's `grantedBy`
and `internalClauses` in `x-crucible-requires`, and the sentences in each
operation's description.

### Operation schemas

A reference is generated in one of three schema modes, each a valid
`crucible.describe/1` document, and a consumer must handle all three:

| Mode | `inputSchema`, `outputSchema` | Root `schemas` |
|---|---|---|
| `Inline` (default) | A self-contained schema: the root type's definition, with `$defs` holding every definition it reaches | Absent |
| `Shared` | `{"$ref": "#/$defs/<key>"}`, where `<key>` is the input or output type's id with `#` as `.`, resolved against the root `schemas`; for an operation without an input or output, the same empty-object schema as `Inline` | `{"mode": "shared", "$defs": {...}}`: every definition an operation schema reaches, once |
| `Omit` | Absent | `{"mode": "omit"}` |

The root `schemas.mode` names the mode; a description without `schemas`
is `Inline`. A consumer that does not know a mode treats the operation
schemas as absent.

In `Shared` mode, the schema an operation would have inline is the
definition its `$ref` names, with a `$defs` of the definitions it
references, directly or through another. That is the inline schema
less the definitions nothing references (an inline schema also lists
the type of a member whose own constraints replace it), so it validates
the same documents. `CrucibleExplorer.operationSchema(description,
operation, "inputSchema")` rebuilds it, and returns `null` in `Omit`
mode, where a reader derives what it needs from `shapes`. A removed
operation's older entry in `versions` keeps its schemas inline in
`Shared` mode, since its definitions are an older release's, and has
none in `Omit` mode. Sharing writes each definition once: Leyline's
description is 5.8 MB inline, 4.2 MB shared and 3.4 MB without schemas.

| Binding field | Type and meaning |
|---|---|
| `labels`, `body` | Model member-name arrays |
| `query`, `headers` | Ordered arrays of `{member, name}`; model member to wire parameter/header name |
| `timestampFormats`, `headerEncodings` | Member-name maps of resolved formats/encodings |
| `payload` | Null or `{member, kind, mediaType}` |

### Shapes, members, and errors

| Object | Fields and types |
|---|---|
| Each shape | `id`, `name`, `kind`: strings; `internal`, `sensitive`: booleans; common `documentation`, `notes`; `members`: ordered member array |
| Simple/collection metadata | `constraints` |
| Structure/union metadata | `error`: null or the error metadata below |
| Enum/intEnum metadata | `values`: ordered `{name, value, internal, documentation, notes}` objects; values are strings or integers |
| Each member | `name`, `wireName` (equal to `name`), `target`, `targetName`, `targetType`: strings; `required`, `nullable`, `clientOptional` (always `false`: a member's optionality is the same for clients), `sensitive`, `internal`: booleans |
| Member semantics | `default`: model default or null; `wireDefault`: resolved top-level wire default or null; `constraints`; `timestampFormat`: resolved format; common `documentation`, `notes` |
| Constraints | `length`, `range`: null or objects with nullable `min`/`max`; `pattern`: nullable string; `uniqueItems`: boolean |
| Error metadata | `shape`, `wireCode`: strings; `bodyDiscriminator`, `discriminatorHeader`: nullable body code/header name; `protocolHeaders`: fixed response headers; `status`: integer; `fault`: `client` or `server`; `retryable`: null or `{throttling: boolean}`; `bindings`: resolved error response bindings; `sample`: `{generated: true, message, fallbacks}`, a generated error response |

Version 1 shape kinds are `unit`, `boolean`, `string`, `byte`, `short`, `integer`,
`long`, `float`, `double`, `bigInteger`, `bigDecimal`, `timestamp`, `document`,
`blob`, `enum`, `intEnum`, `list`, `map`, `structure`, and `union`.

### Release history

The reference describes the current release and dates each element from
the chain of frozen releases and their migrations, never from a
hand-written `@since` (decisions 77 and 78 in
[idl/decisions.md](idl/decisions.md);
[api-versions-clients.md](api-versions-clients.md#api-documentation-across-releases)).
`crucible_ir::versions` derives it, once, from the audience-projected
model. An external projection marks the older releases rather than
projecting them, since only the reference reads them;
`crucible_ir::versions::visible` projects them where they are read, best
effort: each older model without its internal API, never refused (a frozen
release with a required internal member, public since, still documents
the current one). It keeps a step only when the audience sees every id the
step names on each side (`crucible_ir::versions::named`: the member's
older name, an added value or error and its downgrade, a reshape's new
member, a removed operation), and lists only the replaced members of a
reshape and the error members it sees. So external output never names
internal API, not even in history: a change only internal API saw dates
nothing.

Every operation, shape, member and enum value object has `history`:

```json
"history": { "added": "v2", "changed": ["v3"], "missing": [] }
```

| Field | Type | Value |
|---|---|---|
| `added` | string or `null` | The release since which every release has the element, following `rename` steps: walking back from the current model through the frozen releases, the oldest one that still has it, so an element dropped and added again is dated by its latest addition. `null` when the oldest supported release has it, which stays true when an old release is dropped. An element not frozen yet is added in the current release |
| `changed` | string array, oldest first, unique | Each release whose migration has a step naming the element among its `subjects` |
| `missing` | string array, oldest first | The supported releases that see an older definition without the element, because it is a member of a structure a later `reshape` restores, or of a removed operation's own input or output, or a member added since to a message a release sent as a payload and its projection sends so again, whose body has no place for it: that release and those before it (decision 74). Empty for nearly everything |

An element is identified by its id (`Shape`, `Shape$member`, `Enum$VALUE`,
an operation's id); a member or enum value renamed in a migration is the
same element under its older name before it. `added` says when the
element came into the API, not which releases can use it. Older releases
are served as projections of the current model (phase 5b of
[api-versions-clients.md](api-versions-clients.md#order)), so an addition
reaches every supported release except the ones `missing` lists. A
renderer shows `added` and falls back to `notes.since` when it is `null`.

An older release's reference ([Every release's reference](#every-releases-reference))
dates each element where it comes from (decision 79). What undo restored
from frozen release `r` (a reshaped structure and its members, a removed
operation and its own shapes, a retyped member) has the `added` and
`missing` of the chain that ends at `r`, so an operation `v2` added and
`v3` removed is added in `v2` in `v1`'s reference too. Its `changed` is
that chain's, the release whose migration restored it, and every later
release with a step naming what it became, followed through the renames,
so a member `v3` retyped is changed in `v3`, and in each release that
renamed or changed it since, also after a later step removed it. Anything
else is dated as the current reference dates it, under the name the
release uses: a member renamed since carries
the dates of the member it became. The `versions` block is the current
reference's.

The root's `versions` is always present: `null` for a service without an
`api_version`, an object for every `.cru` service, its keys sorted as
everywhere in the document:

```json
"versions": {
  "carrier": { "kind": "header", "name": "Crucible-Version" },
  "current": "v3",
  "releases": [
    { "changes": [], "current": false,
      "documentation": { "html": "", "markdown": "", "text": "" },
      "from": null, "name": "v1", "retired": ["example.shop#PingItems"],
      "sunset": "2027-01-01",
      "sunsetDocumentation": { "html": "...", "markdown": "...", "text": "..." } },
    { "changes": [
        { "documentation": { "html": "", "markdown": "", "text": "" },
          "kind": "rename", "member": "title",
          "older": { "member": "name", "shapes": {} },
          "shape": "example.shop#GetItemOutput",
          "subjects": ["example.shop#GetItemOutput$title"] }
      ],
      "current": true,
      "documentation": { "html": "...", "markdown": "...", "text": "..." },
      "from": "v1", "name": "v2", "retired": [], "sunset": null,
      "sunsetDocumentation": { "html": "", "markdown": "", "text": "" } }
  ]
}
```

| Field | Type | Value |
|---|---|---|
| `current` | string | The current model's `api_version` |
| `carrier` | object | `{kind: "header", name: "Crucible-Version"}`: where a client names its release, the one carrier until a protocol declares another |
| `releases` | array, oldest first, current last | The supported chain: the service's older releases, then the current model |
| release `name`, `current` | string, boolean | The release's name; `current` is `true` for the last only |
| release `from` | string or `null` | The release before it, whose migration made this one; `null` for the oldest supported |
| release `documentation` | common documentation object | The `///` of `migration "<name>" from ..`; empty for the oldest |
| release `sunset`, `sunsetDocumentation` | string or `null`; common documentation object | The date after which the release may be refused, declared by the migration from it, and that `sunset` step's `///`; `null` and empty for the current release |
| release `retired` | operation-ID array | Operations this release has that the next one dropped under a `compatibility.operation` exception: this release and those before it no longer serve them. Only those the audience sees |
| release `changes` | array, in declaration order | One object per step of the migration to this release, those whose subjects the audience sees; empty for the oldest |

Documentation is rendered as everywhere in the document: a doc link in a
migration's or step's documentation to something the current model has is
an anchor, and one to what only an older release had (a removed operation,
a member's older name) is its text. So is one to internal API in an
external description: the projection drops the link's target, and a
migration's documentation is kept as written, so write it for the
audience that reads it.

Every change has `kind`; `subjects`, the ids the step names on its newer
side, which `history.changed` reads (for `removeOperation`, the older
operation's); `documentation`, the step's `///`; and `older`, what a client
of the release before (`from`) sees instead, in model terms. A change's
own fields name the newer side:

| `kind` | Fields | `subjects` | `older` |
|---|---|---|---|
| `rename` | `shape`, `member`: the member's new name | the member | `{member, shapes}`: the older name |
| `require` | `shape`, `member` | the member | `{required: false, filled, default, shapes}`: `filled` is `"default"`, with `default` the wire value an omitted member gets, or `"service"` (`require .. by hook`), with `default` `null` |
| `addEnumValue` | `shape`, `value`: the new value's name | the enum | `{value, shapes}`: the value older clients receive instead |
| `addError` | `operation`, `error` | the operation | `{error, members: [{member, from}], shapes}`: the error older clients receive, and which of the new error's members (`from`) fill which of its members |
| `move` | `operation`; `method`, `uri`: the current route, strings or `null` | the operation | `{method, uri, shapes}`: the older route |
| `reshape` | `shape`, `members`: the older members it replaced, `into`: the member they became | the structure | `{shape, shapes}`: the older definition's id, its entry in `shapes` |
| `retype` | `shape`, `member`; `target`: the new target's id, a string or `null`; `by`: `"hook"` or `"conversion"` | the member | `{member, shapes}`: the older member, as a member object (target, constraints, default, and its `history`), or `null` |
| `removeOperation` | `operation` | the older operation | `{operation, shapes}`: the older operation, as an `operations` entry with its `history` |
| `behavior` | `operation`, `name` | the operation | `null`: the documentation says what changed |

`older` is self-contained: its `shapes` maps, by id, every shape the older
definition reaches that the document's own `shapes` does not hold as the
same definition (an older target the current model no longer has, or has
changed), and always the older definition of a `reshape`. Each entry is a
`shapes` entry rendered from the older release's model, as the document's
audience sees it, with its `history` dated within the chain that ends at
that release. The kinds that reach no older shape carry an empty map.

#### `changes.json`

Beside `describe.json`, `changes.json` holds the same release chain alone,
for a documentation site that builds a changelog or a feed without reading
the whole description. It follows the same rules (UTF-8, sorted keys, no
clocks or paths), and its `versions` is the value `describe.json`
holds:

```json
{
  "format": "crucible.changes/1",
  "service": "example.shop#Shop",
  "versions": {}
}
```

`service` is the service's id. Consumers must reject an unknown `format`
and ignore unknown fields; additive fields may join version 1.

### Wire examples

Each example has `title`, `documentation`, `allowConstraintErrors`, and nullable
`input`, `output`, and `error`. A message object contains `labels` (member to text),
`query` (ordered `{name, value}` pairs, including repeated values), `headers`
(wire name to encoded text), `body` (wire document or null), and `payload`.
Input messages additionally carry `method` and
the percent-encoded `uri`, including literal and modeled query parameters, and
merge required protocol headers. Body keys use wire member names and timestamps
use their resolved formats. Header lists use the shared wire formatter; media
type headers are base64 encoded.

Raw blob payloads use `{kind, mediaType, encoding: "base64", value}` so the JSON
contract can preserve bytes; send decoded bytes as the HTTP payload. Other
payloads use `encoding: "identity"`. Error examples include `shape`, `status`,
`wireCode`, and `message`, with the protocol discriminator in the body or header
as appropriate.

### Generated samples

Every operation also carries a `sample`, and every error's metadata a
`sample`, generated from the model alone (`crucible_codegen_common::sample`)
so a reader sees a realistic request and response where the model declares
no `example`. Explicit examples stay authoritative: a sample is labelled
`generated: true`, and the renderers show it, headed "Generated sample",
only for an operation without examples. A sample knows only the model: it
meets the types and constraints, and nothing the service checks beyond
them (a query its parser accepts, an id that exists), which the renderers
say beside it. An `example` is how a model shows a value that works.

A sample's `input`, `minimalInput` and `output` are wire messages in the same
form as an example's, built by the same code: labels, query, headers, body,
payload, and for inputs the method and percent-encoded URI. `input`
includes every optional member, for a complete picture; `minimalInput` has
only what the server requires (required members without a default), and is
always present, so a reader need not compare the two. An error's `message` is its response as
an error example's would be. Values follow the model, deterministically:

| Shape | Sample |
|---|---|
| string | matches its `pattern` within its length bounds; open parts spell the member name, fixed runs (an id's body, a hash) vary; without a pattern, the member name, padded or cut to its length |
| idempotency token | a fixed UUID, when its constraints allow one |
| integer kinds, floats, decimals | 1 (1.5 for fractional kinds), moved to the nearest bound when outside the range; a bound is used as the model writes it, and `bigInteger` and `bigDecimal` are exact past 64 bits |
| boolean | `false` |
| enum, intEnum | the first value |
| timestamp | 2026-01-15T09:30:00Z, in the member's resolved format |
| blob | the member name's bytes within the length bounds, base64 |
| document | `{}` |
| list, map | one entry, or the minimum length up to 100; distinct for `unique` lists (strings grow longer where a pattern allows few values) and for map keys |
| union | the first member, or the first that does not close a cycle |
| a member with a default | the default |

Recursion stops where a cycle would close: an optional member that would
contain its own ancestor is omitted, a list or map of it is empty, and past
six levels of nesting only required members are included. The pattern
generator supports anchors, literals and escapes (`\d`, `\w`, `\s`, their
complements, `\xHH`, `\uHHHH`, `\cX`), `.`, character classes with ranges and
negation, capturing and `(?:)` groups, alternation, and the quantifiers `?`,
`*`, `+`, `{n}`, `{n,}` and `{n,m}`, lazy or not. Each generated string is
checked against the compiled pattern and length. Strings and blobs stop at
1024 characters or bytes. A header, path label or query value avoids
control characters and white space at either end, which HTTP does not
carry intact, trying other values of its pattern first. A value that cannot
be generated (a word boundary, a back reference or look-around, bounds no
string meets, a minimum past those limits, a header value its pattern
leaves no other choice for) becomes a readable placeholder and an entry in the sample's
`fallbacks`: `{path, shape, pattern, reason}`, where `path` names the value
as example diagnostics do (`input.name`, `input.tags[0]`) and `shape` the
member that constrains it. An empty `fallbacks` means the sample passes the
model's own validation, the check `example` blocks are held to; a test
holds every `tests/models` package to that, and checks any other package
named in `CRUCIBLE_SAMPLE_PACKAGES`:

```sh
CRUCIBLE_SAMPLE_PACKAGES=path/to/model cargo test -p crucible-codegen-common --test sample -- --nocapture
```

The [`rules.examples` policy](api-policy.md#example-coverage) reports the
operations that rely on a generated sample.

## The `crucible.sdks/1` contract

`sdks.json` describes the SDKs a service declares in `crucible-sdk.toml`
(see [releasing generated SDKs](sdk-releases.md)), so a documentation site
can show, beside each operation of `describe.json`, how each SDK calls it.
Each client generator builds its part from the same naming functions and
collision allocators the code it emits uses, so the names are the ones the
package declares, suffixes and keyword escapes included (TypeScript's
`paginateListThings_2`, Rust's `list_things_pages_2`, `member_build` and
`r#type`, Kotlin's backticks, C#'s `@`). Endpoints, default middleware and
package names come from the SDK file, with defaults resolved: an unset
`client_name` is the generator's own class name, and an unset Rust
`package` is `{service}-sdk`.

It follows `crucible.describe/1`'s rules: UTF-8 JSON, object keys sorted
recursively, operations keyed and sorted by absolute operation shape ID,
member arrays in model order, nullable fields always present as JSON
`null`, and no clocks, build paths, environment or machine-specific
values: the same SDK file and model give the same bytes. Consumers must
reject an unknown `format`, ignore unknown fields, and handle additional
`language`, `ecosystem` and `style` strings. Additive fields may join
version 1.

A reference's `sdks.json` lists the SDKs its audience may see: an
external reference lists the external SDKs, an internal one every SDK.
Of those, it lists the SDKs of the release it documents: a reference of
the current release lists the SDKs without `api_version`, and one
generated with `--api-version v1` the SDK lines of `v1`
([api-versions-clients.md](api-versions-clients.md#5c-one-sdk-line-per-release)),
so every snippet names the types its pages do; `http` is that release's
request. `crucible sdk describe` describes every SDK it selects, each
from its own release's line.
Each SDK describes its own audience's operations, so an operation may be
absent from an SDK that does not expose it; a sender-signed operation
(`sender` in `describe.json`) is in no SDK. The document is refused when
an SDK would not generate, naming every such SDK. Describing reads
neither the environment nor the SDKs' README and license files.

```json
{
  "format": "crucible.sdks/1",
  "service": "example.weather#Weather",
  "sdks": { "ts": {} },
  "http": { "endpointEnv": "WEATHER_ENDPOINT", "tokenEnv": "WEATHER_TOKEN", "operations": {}, "guide": {} },
  "lines": { "v1": ["ts-v1"] }
}
```

`lines` (additive, always present) names the SDKs of the other releases
this audience may see, by release name, each list sorted: the SDK lines a
reference does not describe, so a site that renders only the current
release's reference knows they exist and can link the reference
generated for each. It is empty in a document from `crucible sdk
describe`, which describes every SDK it selects.

| Field of each SDK (keyed by its `[sdk.<name>]`) | Type and meaning |
|---|---|
| `name`, `language`, `audience` | The SDK's name, its `crucible generate` target (`rust`, `ts`, ...) and `external` or `internal` |
| `package` | `{ecosystem, name, import, imports, qualifier}`: `ecosystem` is `cargo`, `npm`, `pypi`, `go`, `maven`, `nuget`, `swiftpm`, `pub`, `composer`, `rubygems`, `cmake` or `cran`; `name` is the coordinate its tool installs, without a version (a crate, npm or PyPI name, a Go module path, Maven `group:artifact`); `import` is what source code names (a crate path, import specifier, module, Java package, namespace or header); `imports` are the source lines a snippet starts with; `qualifier` is the prefix the package's model types take after them (Go `weather.`, Ruby `Weather::`, TypeScript `models.`, empty where the imports bring them in unqualified; a Go package named like a standard-library package its types need, `time` or `big`, is imported as `timesdk` or `bigsdk`) |
| `client` | `{name, construct, statements, fallible}`: the client type, and native source that constructs it: an expression, or with `statements` a statement sequence declaring a variable `client` (C, Java). `fallible` says construction can fail: Go's constructor also returns an `error`, Swift's throws (`construct` carries its `try`), C's reports one |
| `endpoint`, `endpointEnv` | The endpoint generated into the client, or null; the environment variable an `endpoint = { env = ".." }` names, or null. A variable is never read: `endpoint` is then null, and since a released SDK always has that endpoint generated in (`crucible sdk generate` and `build` refuse an unset variable), `construct` takes none. Without any endpoint, `construct` reads a variable named `endpoint` (PHP `$endpoint`) |
| `middleware` | Default middleware, in order: `{name, headers}`, such as `{"name": "content-sha256", "headers": ["x-amz-content-sha256"]}` |
| `operations` | Operation ID to the operation object below |
| `guide` | The package's generated guide, below: how to install it, construct its client, page, handle errors and retry |
| `public` | Whether configuration declares a publicly installable channel. The SDK must be external and have `private = false`. Git qualifies, as do npm channels with `access = "public"` or unscoped packages on the public npm registry with access omitted. Set `private = true` on SDKs with restricted Git repositories. Crucible uses the configured flag without checking remote permissions. SDKs without a channel have `false` |
| `released` | Whether a released version was named for the SDK (`--sdk-version`, or the release that built the reference). `true`: `guide.install` fetches that release. `false`: the SDK is described as a development build, whose version is on no registry, so a site shows no install step for it |

#### SDK guides

`guide` is what the package's generated `README.md` says
([clients](clients.md#generated-package-documentation)), as data, so a
documentation site shows each SDK's install steps and rules without
writing them again. The README is rendered from the same sections, so the
two cannot disagree. It is always the generated guide: a `readme`
configured in the SDK file replaces the package's file, never this.

| Field | Type and meaning |
|---|---|
| `language`, `fence` | The language as a reader names it (`TypeScript`, `C#`) and the Markdown code-fence language of its snippets (`ts`, `csharp`) |
| `version` | The package version the install steps name, or null. `--sdk-version <name>=<version>` on `crucible generate docs` (`crucible_codegen::sdks::file_at`) names each SDK's released version, and its guide then installs that version from its release channel, a Git channel's tag included. Without one the SDK is described as a development package (`0.0.0-dev`, no Git tag): the file's own `version` is a floor a release may raise ([sdk-releases.md](sdk-releases.md)), so it is never assumed. Go has no package version of its own: its version is the Git tag `go get` selects (`go get module@v1.2.3` reports `1.2.3`), and beside an unpinned `go get`, which installs the latest release, it is null. A version for an SDK the file does not declare is refused |
| `refersTo` | How source code names the package: `package.import`, or the alias the language uses (Go) |
| `install` | `{commands, manifest, note, noteHtml}`: shell lines that add the package, version included; null or `{fence, text}`, a manifest entry to add instead of or beside them (a `Cargo.toml` dependency, a Maven `<dependency>`); and null or one Markdown paragraph, with `noteHtml` the same as sanitized HTML. The steps follow the SDK's release channel: a private package, or one released by Git tag, has a `note` naming where it is released and no command that would install its name from the public registry; a scoped npm package on another registry configures its scope's registry first. A private TypeScript package on its own registry, and a private Rust crate released by Git tag, also say in `note` that the caller's own credentials are needed, and how npm or Cargo is given them |
| `sections` | Ordered `{id, title, markdown, html}`: `client` (the imports and statements that construct the client, and how it authenticates), `call` (one complete call), `types` (the language's type for each simple API type the service uses, as its generator spells it, then how the language writes named types, lists, maps and optional members; from the generators that provide it, Rust and TypeScript so far), `pagination`, `streaming` (how to read and close a response stream, for generators that provide this section), `errors`, `retries` and `links`. The guide includes each optional section when the service and generator provide it. `markdown` is the section's body without its heading; its code blocks are fenced with `fence`. `html` is the same body rendered and sanitized as documentation's `html` is ([Common documentation and notes](#common-documentation-and-notes)): raw HTML is escaped, active URL schemes are removed, a code block is `<pre><code class="language-<fence>">` and a table a `<table>`, so a reader inserts it without a Markdown renderer. Consumers must ignore an `id` they do not know |

Model text in a guide is escaped as in the README: a title or a link name
cannot add a heading, a link or an HTML comment.

Every spelling in an SDK entry (the client's name and `construct`, input,
output and member types) resolves in a source file that starts with
`package.imports`, and model types carry `package.qualifier`.

| Operation field | Type and meaning |
|---|---|
| `method` | The method or function a caller invokes |
| `asyncMethod` | A separate asynchronous method, or null (Java `listCitiesAsync`, C# `ListCitiesAsync`) |
| `optionsMethod` | A separate method taking per-call options, or null (Rust `list_cities_with_options`) |
| `paginators` | Null when the operation is not paginated; else the methods that page through it (TypeScript `paginateListCities`, Java `listCitiesPages` and `listCitiesPagesAsync`, C `..._pages_new` and `..._pages_next`) |
| `input`, `output` | Null when there is no modeled value; else `{type, style, fallible, members}` |
| `snippet` | A complete program calling the operation, described under [Snippets](#snippets) |
| `paginatedSnippet` | Null when the operation is not paginated; else the same program paging through its results |

`type` is the native type, qualified as above. `style` says how a caller
builds an input or reads an output, and each member's `name` is the
identifier that style uses. `fallible` is true when finishing an input's
builder can fail at the call site (Rust's `build()` returns a `Result`
when a required member has no default). Each member is
`{member, name, type, optional}`: the model member name, the native
identifier, the native type, and `optional`: for an input, whether the
caller may leave it out of the style's form, as the generated code allows
(a member with a modeled default that the server or builder applies, an
idempotency token the client fills); for an output, whether it may be
absent. The type is what the style's form takes or
yields: the value's type (`bigint`, `Date` and `Uint8Array` in
TypeScript; `i64`, `runtime::Document`, and `Box<Node>` for a recursive
member, in Rust),
unless the language's field holds a wrapper a bare value does not convert
to (Go's `weather.Optional[string]`, set with `weather.Some(value)`).

| Input `style` | A caller writes | Languages |
|---|---|---|
| `object` | an object literal of `name: value` properties | TypeScript |
| `builder` | `Type::builder().name(value).build()` (Rust; `?` when `fallible`), `Type.builder().name(value).build()` (Java) | Rust, Java |
| `keywords` | the type's constructor with named arguments: `Type(name=value)` | Python, Swift, Dart, PHP, Ruby, R |
| `fields` | a value whose fields are set: Go `&weather.Type{Name: value}`, C# `new Type { Name = value }` | Go, C# |
| `positional` | the type's constructor with its members as arguments: those with `optional` false first, then the optional ones, each in model order; trailing optional ones may be left out | C++ |
| `dsl` | `Type { name = value }`, or the method's DSL block | Kotlin |
| `setters` | `name(&input, value)`: each member's setter function | C |

| Output `style` | A caller reads | Languages |
|---|---|---|
| `properties` | `output.name` | TypeScript, Python, C#, Kotlin, Swift, Dart, PHP, Ruby |
| `methods` | `output.name()` | Rust, Java |
| `fields` | `output.name` (struct fields) | Go, C++ |
| `functions` | `name(output)`: each member's getter function | C |
| `elements` | `output$name` | R |
| `async-iterator` | `for await (const item of output)` (TypeScript; the native type is `models.ResponseStream<models.Item>`) or `await foreach` (C#) | TypeScript and C# response streams |
| `async-next` | `while let Some(item) = output.next().await` | Rust response streams |
| `iterator` | Python: `for item in output` inside `with`; the asynchronous client returns `AsyncResponseStream` for `async with` and `async for`. Java: `output.hasNext()` and `output.next()` within try-with-resources | Python and Java response streams |
| `next-value` | `for output.Next()` with `output.Value()` and a final `output.Err()` check | Go response streams |
| `flow` | `output.items.collect { item -> ... }` within `use` | Kotlin response streams |
| `iterator` | Read each item with `<operation>_next` in C or `next()` in C++. The native type describes each item. | C and C++ response streams |
| `pull-iterator` | `item <- output$next_item()`; the output type describes each item | R response streams |

SDK calls follow the language's conventions. Streaming calls return a live
response with its own iteration and cleanup methods.

| Language | A call |
|---|---|
| TypeScript | `await client.method(input)`; a paginator is an async iterator: `for await (const page of client.paginator(input))` |
| Rust | `client.method(input).await?`; a paginator yields pages |
| Python | `client.method(input)`; the async client (`Async` before the client name) has the same methods to `await` |
| Go | `client.Method(ctx, input)` returns `(output, error)`; a paginator's `HasMorePages()` and `NextPage(ctx)` |
| Java | `client.method(input)`; `asyncMethod` returns a `CompletableFuture` |
| C# | `client.Method(input)`, or `await client.MethodAsync(input)` |
| Kotlin | `client.method(input)` from a coroutine |
| Swift | `try await client.method(input)` |
| Dart | `await client.method(input)` |
| PHP | `$client->method($input)` |
| Ruby | `client.method(input)` |
| C++ | `client.method(input)` for a buffered response. For a stream, call `client.method(input, stop_token, options)`, read with `next()`, and cancel or destroy the stream to close it. |
| C | Call the operation function with the client, input, result and error for a buffered response. Free the result with the accompanying `_result_free` function. For a stream, pass the stream options, cancellation callback and its context, a stream out-pointer, an opening result and an error. Free the opening result with `<prefix>_result_free` and the stream with `<prefix>_stream_free`. |
| R | `client$method(input)` |

### Snippets

Each operation's `snippet` is a complete program in the SDK's language,
generated by its client generator from the names above, so it compiles
against the package that SDK file generates: the imports; the client
constructed with its bearer token, read from `{SERVICE}_TOKEN`
(`WEATHER_TOKEN`), and with its endpoint from `{SERVICE}_ENDPOINT` where
none is generated in; a comment naming the headers the client adds itself
(`Authorization`, `Crucible-Version`, and each default middleware's, such
as `x-amz-content-sha256`); the input, written with native literals of
real values; the call; each top-level output member read; and one modelled
error handled by its generated type. The values are the operation's first
`example` with an input, or else its generated [sample](#generated-samples)
with every member, less any optional member whose sample is longer than 160
characters of JSON, and a comment says which. Either way the idempotency
token is left out, for the client to fill: a fixed token in copied code
would replay one logical request. So is a paginated operation's input
token: the call asks for the first page, and a sample's token (such as
`"nextToken"`) is none the service issued. A page token with a modelled
default is written at its default instead, the first page's value. A member with a modelled default that the
example leaves out is written with its default, since some languages'
constructors require it. An instant outside the years 0001 to 9999, which
RFC 3339 parsers refuse, is built from its seconds where the language
otherwise parses calendar text. Values keep their types: `long` is a TypeScript `bigint`, a
timestamp is the language's instant type, a blob its byte type, an enum or
union its generated value, and optional members take whatever presence
wrapper the language's field needs. The error is the one an example shows,
else the operation's first declared error, else the service's.

`paginatedSnippet` is the same program iterating the generated paginator
(`paginators[0]`), without the input token, printing each page's items,
and handling the same modelled error where a later page can fail with it.
Snippets are deterministic, contain no credential, and are compile-checked
per language by its qualification script against the Weather and Samples
models (Samples' `Edges` example holds both ends of `long`, `bigInteger`
and `bigDecimal` past 64 bits, instants with nanoseconds, before the epoch,
with an offset and at both ends of the calendar, and nulls in a sparse
recursive map and list) (`tools/test-ts.sh`, `tools/test-consumers.py` for Rust, and each
`tools/test-<language>.py`). The same snippet appears in the generated
package's `README.md` and `AGENTS.md` ([clients](clients.md#generated-package-documentation)).

### Raw HTTP requests

`http` describes each operation's request for a caller without an SDK, at
the widest audience among the listed SDKs. Like every SDK, it leaves out a
`@sender` operation, which a third party calls. It is a fixed name beside
`sdks`, not an SDK entry, so it never collides with an `[sdk.<name>]`.

| Field | Type and meaning |
|---|---|
| `endpointEnv`, `tokenEnv` | The environment variables the snippets read the endpoint and bearer token from; `tokenEnv` is null for a service without bearer auth |
| `operations` | Operation ID to `{method, uri, headers, body, bodyEncoding, example, omitted, snippet}` |
| `guide` | `{language, fence, sections}`: how to call the API without an SDK, in sections of the shape an SDK's `guide` has (`id`, `title`, `markdown`, `html`) |

`guide` is to a caller without an SDK what an SDK's `guide` is to its
language, so a site shows both with one page. `language` is `HTTP` and
`fence` `sh`; it has no `install`. Its sections, by `id`:

| `id` | Says |
|---|---|
| `request` | The endpoint and token variables the commands read (the endpoint is the one the listed SDKs call, where those that name one agree), and each header to send with its value and the requests it goes on: the ones every command here sends |
| `call` | The operation the SDK guides call, as a command, and its response: the example's the command sends, else the generated sample's. A payload of bytes is named by its media type, and a stream as server-sent events |
| `types` | The JSON each simple API type the service uses is written as, then structures, lists, maps, enums and unions |
| `pagination` | How to follow the pages, naming where the token is read from and sent (a query parameter or header by the name it is bound to, else the member in the JSON body) where every paginated operation agrees; absent without a paginated operation |
| `errors` | An error on the wire (one with a JSON body where the service has one: the model's first example, else a generated sample) and how to tell errors apart; absent without a modelled error |
| `retries` | When a retry is safe, and the idempotency token a caller sends itself, placed as a page token is where every operation that takes one agrees |

The request is the one `describe.json` shows: the first example with an
input, else the generated sample, either way without its idempotency
token or pagination input token, wherever it is bound (a query name is
matched percent-encoded, as `uri` writes it; `example` is that example's
title, or null). `uri` is percent-encoded and includes the query. `headers` is an
array of `{name, value}`, sorted by lowercase name: the modeled and
protocol headers (`Content-Type` included wherever a body or payload is
sent), `Authorization: Bearer <token>` for an operation with bearer auth,
`Crucible-Version` when the service names a release, and each default
middleware header the listed SDKs add. `x-amz-content-sha256`
(`content-sha256`) is the SHA-256 of exactly the bytes in `body`, in
lowercase hex, and of zero bytes for an empty POST, PUT or PATCH. `body`
is null without one; else the body as this command sends it: UTF-8 text
(`bodyEncoding: "utf-8"`, a JSON document as sent) when every character
prints, or the bytes in base64 (`"base64"`) for a raw payload and for any
body holding a control (other than a line feed or tab), a format or
bidirectional character, a line or paragraph separator or a byte order
mark. `snippet` is a `curl` command sending that request to
`$WEATHER_ENDPOINT` with `$WEATHER_TOKEN`, the path and query in single
quotes; a base64 body is decoded and piped in, so a pasted command never
carries a raw `\x03` or `ESC [201~`. A header whose value holds a line
break, a NUL or another control cannot be sent: it stays in `headers`,
is left out of `snippet`, and `omitted` lists it as `{name, reason}`.

`crucible_codegen_common::surface::Surface` is the in-memory form, built by
each client generator's `surface(&Service, &Options)` and by
`crucible_codegen::Client::surface`; `crucible_codegen::sdks::document`
assembles the document.

## Reviewing generated changes

Weather and RPC Catalog goldens include every generated file in both audiences,
except the identical renderer files, which have one reviewed copy under
`tests/golden/site`, `describe.js`, which tests compare with
`describe.json`, and `llms-full.txt`, which tests compare with the pages.
`tests/golden/schemas` holds Weather's description in the `Shared` and
`Omit` modes, which the renderer's tests read.
The Catalog fixture covers documentation notes, pagination, unions, enums,
idempotency, RPC headers, timestamp examples, and arbitrary-precision wire values.
The Links goldens (`tests/models/doc-links`) cover doc links in both audiences.
The History goldens (`tests/models/version-history`) cover release history
in both audiences: three releases, every kind of step, a retired operation
and two steps on internal API that only the internal reference lists. The
Versioned golden is the e2e versioned service's reference
(`e2e/weather-service/versioned`), and the Versioned v1 and v2 goldens
the references of its `v1` and `v2` lines, the release notice on every
page. They read their releases through
`crucible_lang::load_versioned_service`, as a build does.
Run the focused tests after intended changes:

```sh
cargo test -p crucible-codegen-common -p crucible-codegen-docs -p crucible-ir
cargo test -p crucible-build --features docs
cargo test -p crucible-codegen --features docs
cargo test -p crucible-cli
```

`crates/crucible-codegen/tests/golden/weather.sdks.json` holds every
language's `crucible.sdks/1` entry for Weather, snippets and the `http`
requests included, and `collisions.sdks.json`
the TypeScript and Rust names that collision suffixes change
(`tests/models/client-docs-surface-collisions`). Each client generator's
`tests/surface.rs` checks that every name its surface gives is declared in
the code it emits.

The renderer itself is tested under Node's built-in runner, against the Weather
and Catalog `describe.json` goldens, a hostile-markup fixture, and a minimal DOM
that runs the real boot path:

```sh
bash tools/test-docs-site.sh
```

`tests/golden/upgrade` holds upgrade guides as `crucible upgrade-guide`
writes them, in both audiences: the e2e versioned service from `v1` and
from `v3` to `v4`, and the History fixture from `v1` to `v3` and to `v2`.
The reference goldens of both carry the same guides as pages.

Use `CRUCIBLE_BLESS=1 cargo test -p crucible-codegen-docs` only for an intended
output change, then review the golden diff. Tests also verify audience isolation,
link targets, determinism, collected diagnostics, output ownership, stable
exports, and preservation on failed generation.
