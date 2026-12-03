# Swift clients

[All clients](../clients.md) · [Repository overview](../../README.md)

`crucible generate swift` emits a Swift 6 package with typed models, async
operations, and `AsyncSequence` pagination. The package uses Foundation's
`URLSession` for HTTP. Its Apple deployment targets are
macOS 12 and iOS 15; the same package builds on Linux.

## Generating and installing

Use your service's `.cru` package directory as described in [preparing a model](../clients.md#preparing-a-model).

```sh
crucible generate swift model \
  --out generated/client --package-name WeatherClient --module-name Weather \
  --package-version 0.1.0 --endpoint https://api.example
swift build --package-path generated/client
```

Add the generated directory as a Swift Package Manager dependency and depend
on its library product. Package versions are recorded in provenance; publish
the package in a Git repository with a matching version tag for remote SwiftPM
consumers. Generation does not publish a package.

The public client type follows the service name: `WeatherClient` for Weather
and `LeylineClient` for Leyline. Package and module names remain configurable.

## Calling operations

```swift
import Weather

func readCities(accessToken: @escaping @Sendable () async throws -> String?) async throws {
    let client = try WeatherClient(ClientConfig(endpoint: "https://weather.example", token: accessToken))
    defer { client.close() }
    _ = try await client.createCity(.init(name: "London"))
    for try await page in try client.listCitiesPages(.init(maxResults: 20)) {
        for city in page.cities { print(city.name) }
    }
}
```

## Models and precision

Models are top-level types in the generated module. Structures are mutable value types, unions are
indirect enums, and string enums retain unknown values through `rawValue`.
Unknown union variants retain their name and `JSONValue`. Lists and maps use
named aliases for Swift arrays and dictionaries.

Optional members use native `T?` properties and typed initializer arguments:
`CreateCityInput(name: "London")`, `output.caption`, and `output.forecast?[key]`.
An omitted or `nil` initializer argument means absent. Assigning `nil` to a
mutable property makes it explicitly null. The companion `namePresence`
property/initializer argument preserves `.unset`, `.null`, and `.value(value)`;
a supplied presence value takes precedence over the ordinary argument. Set it
to `.unset` to restore absence. Required members are initializer arguments. Missing response members receive
modeled defaults; explicit null does not receive a default. `Int64` and raw
numeric tokens in `JSONValue` preserve integers without a floating-point
conversion. `Timestamp` stores whole seconds and nanoseconds. Its `Date`
conversion has Foundation Date's floating-point precision; use the original
timestamp for exact wire round trips. Date-time and HTTP-date formats also
require a date representable by Foundation's calendar formatters.

Blobs are `Data`, encoded as standard padded base64 in JSON. A modeled blob
payload uses raw request and response bytes. Its declared media type applies
to a nonempty request payload. An empty raw response remains a present empty
`Data` value.

## API documentation and string representations

Every generated type, member, enum value, operation and the client carry
DocC comments built from the model's doc comments plus Crucible's own text
for the client, `ClientConfig`, errors and `Pages`; run
`swift package generate-documentation` with the DocC plugin to render them.
The module's DocC catalog, `Sources/<Module>/<Module>.docc/<Module>.md`, is
generated too: its landing page shows how to construct the client and groups
the client, configuration, pagination and error types.
Bare `[name]` references and `@tag` lines in model text are escaped.

The package root carries a generated `README.md` (installing, constructing
the client, one complete call, pagination, errors, retries) and `AGENTS.md`,
the same facts with the package's exact names for a coding agent. Their
programs are the `snippet` and `paginatedSnippet` of the SDK's
[`crucible.sdks/1`](../docs.md#the-cruciblesdks1-contract) entry: top-level
code for a `main.swift` that reads the token (and, without a generated
endpoint, the endpoint) from `<SERVICE>_TOKEN` and `<SERVICE>_ENDPOINT`,
builds the input from the operation's first example (or a generated sample),
and catches one modelled error. SwiftPM installs from a Git repository the
generator does not know, so the README's `.package(url:)` line names an
`OWNER` placeholder. `tools/test-swift.py` builds every Weather and Samples
snippet as its own executable target.

Models conform to `CustomStringConvertible` and `CustomDebugStringConvertible`
and print as `Secret(name=db, password=*** Sensitive Data Redacted ***)`. Unset
members are omitted, nested models and collections recurse, a blob shows its
length, and members that are `@sensitive` (or target a `@sensitive` shape or a
collection of them) print the redaction marker. `debugPrint`, `dump` and
`String(reflecting:)` answer with the same text, so reflection never reveals a
sensitive value. Enums, unions and modeled errors follow the same rule; an
error also shows its transport metadata, without headers or message.

Structures and unions are not `Equatable` or `Hashable`; generated enums are
`Hashable`.

With a service `errorDocs` base, `error.docURL` exposes the static code page or
the page for a known designated reason, including an effective model default.
Explicit null or future reason values use the code page, as do recognized errors
whose modeled decoding fails. Unknown error identities have no URL. The
accessor is generated only for configured services and reads URLs from the
projected model. Transport metadata retains the code URL; a decoded modeled error
can expose the more specific page.

## Permissions

A model that declares typed permissions ([permissions](../permissions.md))
also generates `Permissions.swift`: a caseless `enum Permissions` namespace,
so no model name collides with what it declares; a model without them
generates no file, and a model or module named `Permissions` is
diagnosed. Each resource type with permissions a client may see has an open
permission type named for the resource, `Permissions.GraphPermission`, in the
enum convention: a `RawRepresentable` struct with one static constant per
permission, in declaration order, such as `.read`, documented with the
permission's own documentation. Any string is a value
(`GraphPermission(rawValue: "graph:export")`): one this client does not know,
from a newer server or for a permission it never sees, is kept and encoded
back unchanged. The types are also `Codable`, as their raw string. A
deprecated alias is an `@available(*, deprecated)` constant, and
`canonical()` maps it to its primary; any other value, an unknown one
included, is itself.

`Permissions.all` is the registry: `ResourcePermissions` sorted by resource
type, each with its `resourceType` and `permissions` sorted by value. A
`PermissionDescription` has `value`, `description`, `tier` (`"public"`,
`"permissionOnly"` or `"notGrantable"`, a plain string because a newer server
may add one), `grantable`, `deprecated`, and `aliasOf` (the primary's value,
or `nil`). A grant picker offers only what may be granted:

```swift
import Leyline

let offered = Permissions.all.flatMap { resource in
    resource.permissions
        .filter { $0.grantable && !$0.deprecated }
        .map { (resource.resourceType, $0.value) }
}
let stored = Permissions.GraphPermission(rawValue: grant.permission).canonical() // graph:view reads as .read
```

Internal permissions never appear, whatever audience the client was generated
for. `tools/test-swift.py` builds a separate consumer package against them.

## Transport and errors

Each operation has one overall timeout, including token providers, middleware,
network I/O, and retry delays. Cancellation cancels the active URLSession task
and returns promptly even if a hook ignores cancellation. Hooks should still
cooperate with cancellation so their own work can finish. They run on each
attempt; generated idempotency tokens and serialized input are reused across
attempts. Pagination is lazy, copies its input, and detects repeated tokens.
`Pages` and its iterator are `Sendable`, so main-actor code (top-level code, a
view model) can `for try await` over the pages on any deployment target.

The default transport refuses redirects and does not retain cookies. Credentials
require HTTPS except on loopback. Successful responses without modeled body
members do not read the response body. `close()` cancels the client's owned
transport. An injected `HTTPTransport` remains caller-owned and must honor
task cancellation and the `readBody` contract.

Modeled errors conform to `ServiceError`. Their metadata retains the actual
status, error name, request ID, response headers, and retry traits. Malformed
modeled error members fall back to `UnknownServiceError` with that metadata.
Retry decisions follow [the shared contract](../clients.md). A valid `Retry-After`
overrides jitter, including zero; cancellation and malformed successful JSON
do not retry.

Generation diagnoses naming collisions, GET/HEAD bodies unsupported by
URLSession, recursive collection aliases, and cycles made entirely of required
structure fields. Recursion through optional members, unions, or collections
containing a nominal structure remains representable.

## Response streams

An operation declared with `output stream` opens a `ResponseStream<Item>`.
Use `for try await` to read it. Call `cancel()` if you abandon the response or
keep it after leaving the loop. Task cancellation interrupts an active read.

```swift
let events = try await client.watch()
defer { events.cancel() }
for try await event in events {
    print(event)
}
```

The call deadline covers opening, iteration, and idle time before the first
read. Modeled errors can arrive while opening or during iteration. Invalid
framing, invalid item data, and EOF without a terminal produce
`StreamProtocolError`. Set `maxStreamEventBytes` to limit each SSE frame
and opening error body. The default is 1 MiB and the minimum is 256 bytes.
URLSession decompresses gzip and deflate before the SDK checks the decoded
size. Compression integrity checks follow the platform's URLSession behavior.
Decoding failures reported by URLSession raise `StreamProtocolError`.
The opening retry policy covers eligible failures, including recognized
network interruptions. Reading a successful response never replays the
operation. Streaming calls use `URLSessionTransport`.

After a successful opening, the receive buffer holds at most 4 MiB or
`maxStreamEventBytes`, whichever is larger. An opening error uses
`maxStreamEventBytes` alone. A response that exceeds either buffer limit
closes with `StreamProtocolError`.

See the [response stream profile](../streaming.md).

## Authentication

An operation modeled with bearer authentication sends `Authorization: Bearer
<token>` on every attempt, with the token from `ClientConfig.token`. A provider
returning `nil` or an empty string sends the request without credentials. A
caller-supplied `Authorization: Bearer ...` header bypasses the provider.
Credentials require HTTPS except on loopback.

```swift
let config = ClientConfig(token: { try await session.currentAccessToken() })
```

## Migrating existing callers

Remove the `Models.` qualifier. Use ordinary initializer values instead of
`.value(...)`, and read optional properties directly instead of extracting
`.value`. Move explicit null and presence checks to the companion `...Presence`
API. Names that would shadow the runtime or imported types receive a `Model`
suffix, such as `StringModel`; collisions after mapping are diagnosed.
Regenerate and rebuild the Swift package and its consumers together.

## Qualification

`python tools/test-swift.py` compiles the native package and a separate consumer,
runs shared retry and header fixtures, exercises URLSession and the real weather
service over loopback, and compiles empty and adversarially renamed packages.
`SWIFT` can name a specific compiler executable. CI checks Linux with Swift 6.0.3
and Apple's toolchain on macOS. The complete Leyline projection is compiled
separately. These checks do not establish published-package or authenticated
deployed-Leyline compatibility.
