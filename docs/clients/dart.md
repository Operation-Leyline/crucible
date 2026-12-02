# Dart clients

[All clients](../clients.md) · [Repository overview](../../README.md)

`crucible generate dart` emits typed models, asynchronous operations, and
`Stream` pagination. Generated packages require Dart 3.6.2 or later within
Dart 3.x, `package:http` 1.6. They use the same
runtime on the native VM and in browsers, with no Flutter dependency.

## Generating and installing

Use your service's `.cru` package directory as described in [preparing a model](../clients.md#preparing-a-model).

```sh
crucible generate dart model \
  --out generated/client --package-name weather_client \
  --package-version 0.1.0 --endpoint https://api.example
cd generated/client
dart pub get
dart analyze
```

Add the generated directory as a path dependency, or distribute it through
your package repository. Generation writes a pubspec and provenance manifest;
it does not publish the package. The package owner supplies repository metadata,
license, and release documentation before publishing.

The public client type follows the service name: `WeatherClient` for Weather
and `LeylineClient` for Leyline. Package and module names remain configurable.

## Calling operations

```dart
import 'package:weather_client/weather_client.dart';

Future<void> readCities(TokenProvider accessToken) async {
  final client = WeatherClient(ClientConfig(
    endpoint: 'https://weather.example', token: accessToken));
  try {
    await client.createCity(const CreateCityInput(name: 'London'));
    await for (final page in client.listCitiesPages(
        const ListCitiesInput(maxResults: 20))) {
      for (final city in page.cities) { print(city.name); }
    }
  } finally { client.close(); }
}
```

## Models and precision

Models expose immutable typed properties and const constructors where possible. Collections
remain ordinary Dart collections. Each call snapshots its input before
asynchronous work, and retries reuse the snapshot. Optional members accept
native nullable values and expose native nullable getters: `name: 'London'`
and `output.caption`. An omitted or `null` ordinary argument means absent.
For advanced presence control, use the companion `namePresence` argument/getter:
`Field.unset()`, `Field.nullValue()`, or `Field.value(value)`. A supplied presence
value takes precedence over the ordinary argument. Required members are
constructor arguments. Missing response members receive modeled defaults;
explicit null does not receive a default.

`long` uses `BigInt` so browser compilation preserves the full signed
64-bit range. Other integer types use bounded `int`; floating-point values
must be finite. `Timestamp` stores whole seconds and nanoseconds and preserves
negative fractional epochs. Date-time and HTTP-date text require years 1–9999.
Its `DateTime` conversion uses the platform's DateTime precision; keep the
original Timestamp when exact nanoseconds matter. `JsonValue` retains numeric
lexemes for unknown union variants and document values. JSON nesting is bounded
to 255 levels.

String enums preserve unknown values in their `value` field. Unions are sealed
classes with a generated class for each variant and an unknown variant carrying
its name and `JsonValue`. Blobs are `Uint8List`, encoded as padded base64 in JSON.
Raw blob payloads use bytes directly. An empty response payload remains present;
an empty request payload sends no body or content type.

## API documentation and string representations

Every generated type, member, enum value, operation and the client carry
dartdoc comments built from the model's doc comments plus Crucible's own
text for the client, `ClientConfig`, transports, credentials, errors and
paginators; `dart doc` renders them without warnings. Bare `[name]` references
in model text are escaped so dartdoc does not try to resolve them.

Each package also ships a generated `README.md` (pub's package page and
`dart doc`'s front page: install lines, constructing the client, one
complete call, pagination, errors and retries), an `AGENTS.md` with the
same facts for coding agents, and `dartdoc_options.yaml`, which makes an
unresolved, ambiguous or broken doc reference a `dart doc` error. The calls
in both are the `crucible.sdks/1` snippets ([docs](../docs.md#the-cruciblesdks1-contract)):
per operation, a `Future<void> main() async` program that builds the client
(reading `{SERVICE}_TOKEN`, and `{SERVICE}_ENDPOINT` when no endpoint is
generated in, through `dart:io`), builds the input from the operation's
first example or else a generated sample, awaits the call, prints each
output member and catches one modelled error; a paginated operation's
variant reads its `Pages` stream. `tools/test-dart.py` analyzes every
Weather and Samples snippet against the package it describes.

Models override `toString` and print as
`Secret(name=db, password=*** Sensitive Data Redacted ***)`. Unset members are
omitted, nested models and collections recurse, a blob shows its length, and
`@sensitive` members (or members of a `@sensitive` shape or collection of
them) print the redaction marker. Unknown union variants show only their name.
A modeled error also shows its transport metadata, without headers or message.

Generated enums implement `==` and `hashCode`; structures and unions do not.

With a service `errorDocs` base, `error.docUrl` exposes the static code page or
the page for a known designated reason, including an effective model default.
Explicit null or future reason values use the code page, as do recognized errors
whose modeled decoding fails. Unknown error identities have no URL. The
accessor is generated only for configured services and reads URLs from the
projected model. Transport metadata retains the code URL; a decoded modeled error
can expose the more specific page.

## Permissions

A model that declares typed permissions ([permissions](../permissions.md))
also generates the library `package:<name>/permissions.dart`, which the main
library does not export, so no model name collides with it; a model without
them generates no library, and a package named `permissions` is diagnosed.
Each resource type with permissions a client may see has an open permission
class named for the resource, `GraphPermission`, in the enum convention: a
`value` string and one constant per permission, in declaration order, such as
`GraphPermission.read`, documented with the permission's own documentation.
Any string is a value (`GraphPermission('graph:export')`): one this client
does not know, from a newer server or for a permission it never sees, is kept
and written back unchanged, and `toJson()` lets `jsonEncode` write it as its
value. A deprecated alias is a `@Deprecated` constant, and `canonical()` maps
it to its primary; any other value, an unknown one included, is itself.

`permissions` is the registry: a constant list of `ResourcePermissions` sorted
by resource type, each with its `resourceType` and `permissions` sorted by
value. A `PermissionDescription` has `value`, `description`, `tier`
(`'public'`, `'permissionOnly'` or `'notGrantable'`, a plain string because a
newer server may add one), `grantable`, `deprecated`, and `aliasOf` (the
primary's value, or `null`); both records have `toJson()`. The two record
types are part of the bundled runtime, exported by the library. A grant
picker offers only what may be granted:

```dart
import 'package:leyline/permissions.dart';

final offered = [
  for (final resource in permissions)
    for (final p in resource.permissions)
      if (p.grantable && !p.deprecated) (resource.resourceType, p.value),
];
final stored = GraphPermission(grant.permission).canonical(); // graph:view reads as GraphPermission.read
```

Internal permissions never appear, whatever audience the client was generated
for. `tools/test-dart.py` analyzes the library, then runs and compiles to
JavaScript a separate consumer package against it.

## Transport and errors

Calls return `Future<Output>` and accept a `CancellationToken`. One deadline
covers hooks, network I/O, decoding, and retry delays. Token providers and
middleware run for every attempt; generated idempotency tokens remain stable.
Cancellation returns promptly even when a hook ignores it. Hooks should still
cooperate so their own work can finish. Pagination starts on subscription,
honors pauses, detects token cycles, and cancels its active call when the
subscription is cancelled. Each page has its own deadline.

The default transport refuses redirects and adds `Cache-Control: no-cache,
no-store` to prevent a browser from reusing authenticated responses. Browser
servers must allow this header, Authorization, and modeled headers in their CORS policy; expose response headers used by the model.
Fetch reports refused redirects as transport errors. Browsers control their
own connection and cookie policy; cross-origin credentials are not enabled by
the default HTTP client. Credentials require HTTPS except on loopback.

`close()` closes an owned transport and prevents new calls. An injected
`HttpTransport` remains caller-owned and must honor cancellation and `readBody`.
Successful responses with no modeled body are discarded without draining them.
Modeled errors implement `ServiceError`; metadata retains wire status, name,
request ID, headers, and retry traits even if modeled members are malformed.
Retries follow [the shared contract](../clients.md), with bounded attempts and
cancellable Retry-After or jitter delays.

Generation diagnoses naming collisions, recursive collection aliases, and
GET/HEAD bodies unsupported by browser Fetch. Nominal recursive structures are
supported.

## Response streams

An operation declared with `output stream` returns a
`Future<ResponseStream<Item>>`. The future resolves after the HTTP headers.
Read items with `await for`. Breaking the loop cancels the subscription.
Call `close()` if you abandon an open stream before subscribing.

```dart
final events = await client.watch(cancellation: token);
try {
  await for (final event in events) {
    print(event);
  }
} finally {
  events.close();
}
```

The cancellation token and `ClientConfig.timeout` apply through the last
item and EOF. Modeled errors can arrive while opening or during iteration.
Invalid framing, invalid item data, and EOF without a terminal produce
`StreamProtocolError`. Set `maxStreamEventBytes` to limit each SSE frame
and opening error body. The default is 1 MiB and the minimum is 256 bytes.
Eligible failures can retry during opening. Reading a successful response
never replays the operation. An injected transport must implement
`StreamingHttpTransport` to open streams.

See the [response stream profile](../streaming.md).

## Authentication

Operations that accept a bearer token call `ClientConfig.token` on every attempt;
it may return `null` when no token is available, and the request is then sent
without one.

```dart
final client = WeatherClient(ClientConfig(
  endpoint: 'https://api.example',
  token: () => bearerToken));
```

An `Authorization: Bearer ...` header already on the request (for example a
default header) is sent as is, and the provider is not called. Operations
without bearer authentication send no credentials. Credentials require HTTPS
except on loopback.

## Migrating existing callers

Pass ordinary typed values instead of `Field.value(...)` and read response
properties directly instead of extracting `.value`. Move explicit null
arguments and state checks to the companion `...Presence` API. Const constructors
remain available. Regenerate and rebuild the package and its consumers together.

## Qualification

`python tools/test-dart.py` checks shared retry and header cases,
real HTTP, minimum-version analysis, native and JavaScript consumer compilation,
and empty and renamed packages. Set `DART` to select the SDK executable and
`CHROME_EXECUTABLE` if Chrome is not on its usual path. These checks do not
establish Flutter device, published-package, or authenticated deployed-Leyline
compatibility.
