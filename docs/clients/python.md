# Python clients

[All clients](../clients.md) · [Repository overview](../../README.md)

Generate a typed Python 3.11+ package from your `.cru` package:

## Generating and installing

Use your service's `.cru` package directory as described in [preparing a model](../clients.md#preparing-a-model).

```sh
crucible generate python model \
  --out target/python-sdk --package-name example-sdk --module-name example_sdk \
  --endpoint https://api.example.com
python -m pip install ./target/python-sdk
```

Generation tracks its files in `.crucible`, updates generated files, and removes
obsolete generated files. Handwritten files and native build directories survive
regeneration. Keep the ownership manifest.
The package bundles its runtime and depends only on HTTPX. Set the distribution
version with `--package-version`. `crucible.json` records the generator and
service versions and the SHA-256 of the lowered wire schema.
`crucible-model.json` contains the audience-projected compiled model. Both
records are available as data in the installed module.

The package also carries a generated `README.md`, its PyPI description
(`readme` in `pyproject.toml`): installing, building the client with its
token, one complete call, pagination, errors and retries. `AGENTS.md` says
the same tersely for coding agents, with the exact distribution, module and
method names; it sits beside `pyproject.toml` and, as package data, inside
the installed module, so a project that depends on the package finds it in
`site-packages/<module>/AGENTS.md`. Their code is the `snippet` and
`paginatedSnippet` of the [`crucible.sdks/1`](../docs.md#the-cruciblesdks1-contract)
document: a complete script per operation, built from the operation's first
example input (or generated sample values), that reads its token from
`<SERVICE>_TOKEN` (and its endpoint from `<SERVICE>_ENDPOINT` when none is
generated in). `tools/test-python.py` type-checks every Weather and Samples
snippet with mypy against the generated package.

The public client name comes from the service: `WeatherClient` for
`Weather`, or `LeylineClient` for `Leyline`. Regenerate and replace earlier
`Client` imports and construction sites with the service-specific name.

The async counterpart is `AsyncWeatherClient` or `AsyncLeylineClient`; replace
earlier `AsyncClient` imports in the same migration.

## Releasing to PyPI

Declare the SDK in `crucible-sdk.toml` at the root of your service repository:

```toml
schema_version = 1
model = "model"

[sdk.python]
package = "example-sdk"
module_name = "example_sdk"
out = "generated/python"
description = "Client for the Example API"
license = "Apache-2.0"
provenance = "minimal"
channel = { pypi = "https://upload.pypi.org/legacy/" }
test = [["python3", "tests/sdk_consumer.py", "{artifact}"]]
```

`crucible sdk build` creates a wheel and a source distribution with
`python3 -m build`. It runs the declared tests with `{artifact}` pointing
to the wheel and `{sdist}` pointing to the source distribution. Use
`--first-release python` the first time you build for an empty index.

The minimum Python version remains 3.11. Building the package requires
setuptools 77.0.3 or later for SPDX license expressions and license files.
The `minimal` setting omits the service source and generator revisions
from the packaged records. For metadata keys, verification and publishing
credentials, see [SDK packaging and releases](../sdk-packaging.md).

## Calling operations

```python
from example_sdk import WeatherClient, AsyncWeatherClient, CreateCityInput

with WeatherClient(token=lambda: current_access_token()) as client:
    city = client.create_city(CreateCityInput(name="Oslo"))

async with AsyncWeatherClient(token=async_access_token) as client:
    async for page in client.list_cities_pages():
        print(page.cities)
```

## Models and precision

With service [`errorDocs`](../idl/reference.md#error-documentation), service errors
provide optional `doc_url`. Known designated reasons select their static pages;
absent reasons apply their model default; otherwise absence, null and future
reasons use the error-code page. Unknown error identities have no URL. Recognized errors with malformed fields retain the code page. This
attribute is added only for configured services, which diagnose an error member
that claims the same attribute name.

Models are exported directly from the package and are keyword-only dataclasses.
Pass native values, such as `CreateCityInput(name="Oslo", location=None)`, and
read them directly with `city.city.name`. Lists and maps are ordinary Python
`list` and `dict` values; iterate `page.cities` or use dictionary lookups. `UNSET` omits a member; `None` writes
explicit JSON null. For a clearable input member, omit the keyword to leave
the stored value unchanged, pass `None` to clear it, or pass a value to replace it.
Required input members are constructor arguments.
Timestamps use timezone-aware `datetime`, blobs are `bytes` (base64 in JSON,
raw as a payload), and integer values retain signed 64-bit precision. Unknown enum strings and union alternatives survive decoding
and re-encoding. Modeled exceptions subclass `ServiceError`, carrying typed
modeled fields plus HTTP status, request ID, and headers in `metadata`.

`bigInteger` uses Python `int`; `bigDecimal` uses `decimal.Decimal` and
retains its decimal digits through JSON encoding and decoding. Construct decimals
from strings, for example `Decimal("12345678901234567890.0000000001")`; floating-point
inputs are rejected for `bigDecimal` because their original decimal digits are
already lost. Integer enums use an open `IntEnum` that retains unknown integer
values. Sparse lists and maps accept `None` entries; dense collections reject
them. A list that must hold unique items is checked for duplicates.

Greedy HTTP labels preserve slash separators, and dot-only path segments are
rejected before sending.

Whole-body string payloads use UTF-8 and document/structure payloads use JSON.
Media-type strings bound to headers use base64 per element. Raw modeled error
payloads use the `X-Crucible-Error` response header to select the error type;
the exception still retains the original status, headers, and response bytes.

## Authentication

An operation that accepts a bearer token sends `Authorization: Bearer <token>`.
Pass `token="..."` or a provider, `token=lambda: current_access_token()`; async
clients also await async providers. The provider runs on each attempt, and a
bearer `Authorization` header supplied with `headers=` wins over it. An
operation that accepts no token never calls it. Credentials in headers require HTTPS, with a loopback
exception for tests.

Timestamps keep the nanosecond. Decoded timestamp members are `Timestamp`
(exported by the package), a `datetime` subclass, so code that reads one as a
`datetime` keeps working. It adds `nanosecond` (0 to 999, the part below the
microsecond, as pandas does) and, for exact parts, `seconds` and `nanoseconds`
(0 to 999999999). Years 1 through 9999 only, as `datetime`.

```python
from weather_client import Timestamp
t = Timestamp.parse("2026-03-04T05:06:07.123456789Z")   # RFC 3339; no offset means UTC
t.nanosecond, t.nanoseconds                              # (789, 123456789)
Timestamp.from_seconds(1772600767, 123456789) == t
Timestamp.from_epoch("1772600767.123456789") == t        # epoch seconds, exact decimal
t.to_epoch()                                             # Decimal('1772600767.123456789')
Timestamp.from_datetime(some_datetime)                   # lossless, keeps a Timestamp's nanosecond
t.to_datetime()                                          # plain datetime; drops the nanosecond
```

A plain timezone-aware `datetime` is accepted anywhere a timestamp is sent;
naive ones raise `TypeError`. Equality, ordering, hashing, `isoformat()`,
`repr()`, `replace()`, `astimezone()` and `+`/`-` with a `timedelta` include the
nanosecond; other inherited operations see the microsecond only. Equality and
ordering compare instants, so equal instants in a repeated daylight-saving hour
are equal. Subtracting two timestamps returns a `timedelta`, which stops at the
microsecond, so `a - b` can be `timedelta(0)` while `a != b`; use
`a.nanoseconds_since(b)` for the exact difference in nanoseconds. Model
annotations stay `datetime` so existing callers type-check; use
`Timestamp.from_datetime` or `isinstance` to reach `nanosecond`. `date-time`
text is written in UTC with the fraction trimmed of trailing zeros (up to nine
digits); `epoch-seconds` is written as an exact decimal, never a float, and read
the same way (a `Decimal` or `int`; a `float` is read as its shortest decimal).
Digits finer than a nanosecond raise `ValueError`, as does a non-finite number.
The runtime parses the fraction itself, so nine digits read the same on every
supported Python (3.11 and later). Non-finite floats (`NaN`, `Infinity`) are not
wire values and are refused when sent or read.

## Transport and pagination

Pass `http=httpx.Client(...)` or `http=httpx.AsyncClient(...)` to supply a
transport; the caller retains ownership. The token provider runs on each
attempt. `middleware=[...]` receives the HTTPX request before sending; async
middleware may return an awaitable. Generated idempotency tokens remain
stable through retries without changing the caller's input.

Set `middleware = ["content-sha256"]` in the Python SDK's TOML configuration
to send `x-amz-content-sha256` on every request with a body and every POST, PUT,
or PATCH. Both clients hash the exact serialized bytes, including the empty
body on bodyless writes, and preserve a digest header supplied by the caller.

`max_attempts` includes the first attempt. `base_delay` and `max_delay` control
full-jitter backoff; valid numeric and HTTP-date Retry-After values take
precedence. The retry policy is [shared across clients](../clients.md);
`retry_mode` adds a retry quota or adaptive rate limiting (see
[Runtime policy](#runtime-policy)).
`timeout` defaults to 30 seconds and can be overridden per call. The sync
client budgets retries and sets each HTTPX I/O timeout from the remaining
budget; it cannot interrupt a blocking custom transport. The async client
additionally uses an overall asyncio timeout. Cancellation and malformed successful JSON are not retried.

For [reason-selective errors](../idl/reference.md#retryable-error-reasons),
only listed reasons are eligible for retries. A decoded error with an unlisted
reason returns immediately as a typed error, even when its HTTP status usually
qualifies for retry. Non-throttling matches require a read-only, idempotent, or
token-bearing operation. Throttling matches are also eligible on unsafe
operations.

Each attempt reuses the serialized request and its idempotency token. The
client returns the typed error when attempts run out. A valid `Retry-After`
sets the minimum delay for selective retries, with bounded full jitter added
within the call's configured deadline.

Paginators yield typed pages, copy their input, and reject repeated continuation
tokens. Use ordinary methods when managing continuation tokens yourself.

## Protocol

The generator settles field names, timestamps, and bindings for the Crucible JSON
protocol. Renaming an error's Python class does not change the error code used
on the wire.

## Runtime policy

These follow the cross-language [SDK runtime policy](../sdk-runtime-policy.md);
its shared vectors run in `tests/test_policy.py`.

`retry_mode` selects how much a client may retry. `"legacy"` (the default) is
the behavior above with no further limit. `"standard"` adds a retry quota
shared by every call of the client: 500 tokens, a retry costs 5 (10 after a
transport timeout), a successful call refunds its last retry's cost or adds 1,
so a client stops retrying during a sustained outage and recovers as calls
succeed again. `"adaptive"` is standard plus client-side rate limiting: after
the first modeled throttling error the client measures its response rate and
paces sends with CUBIC, sleeping before an attempt when it is ahead of the
allowed rate. Neither mode changes which failures are eligible for a retry.
Legacy stays the default because it never stops retrying on its own; opt in:

```python
client = WeatherClient(retry_mode="adaptive", max_attempts=5, base_delay=1)
```

`telemetry=` takes a `TelemetryHook` subclass. It receives `OperationStarted`,
then an `AttemptStarted`/`AttemptFinished` pair per attempt (status, error name,
request ID, latency, bytes, endpoint, and the retry reason and delay when
another attempt follows), then `OperationFinished`. Events never carry bodies,
inputs, outputs or error messages; credentials and values bound from
`@sensitive` members are shown as `***` in headers and the request target. A hook that
raises is logged on the `<module>.telemetry` logger and never changes the call.
`OpenTelemetryHook(tracer)` records one span per operation on any
OpenTelemetry-compatible tracer without adding a dependency:

```python
from opentelemetry import trace
from example_sdk import OpenTelemetryHook, TelemetryHook

client = WeatherClient(telemetry=OpenTelemetryHook(trace.get_tracer("weather")))

class Log(TelemetryHook):
    def attempt_finished(self, event):
        print(event.operation, event.attempt, event.status, event.retry_reason)
```

`clock=` replaces the time source used by the retry policy, backoff sleeps and
telemetry with any object providing `now()`, `sleep(s)` and
`async asleep(s)`; tests use it to run deterministically. Call deadlines keep
using the real monotonic clock.

## Permissions

A model that declares typed permissions ([permissions](../permissions.md))
gets a `permissions` module beside `models`; without permissions there is no
such module. It is not re-exported from the package root, so a model named
`GraphPermission` or `PERMISSIONS` keeps its name. Each resource gets an open
string enumeration, `<Resource>Permission`, built like the model's string
enums: one member per permission, in declaration order, whose value is what
grants store (`GraphPermission.READ == "graph:read"`), documented with the
model's docs. A deprecated alias is a member too, whose docstring says
"An alias of graph:read." and carries the deprecation note, as a deprecated
enum value's does.

The enumerations are open: `GraphPermission("graph:export")` succeeds and
keeps the value as an `UNKNOWN` member, so a grant written by a newer server,
or naming a permission internal to the service, survives a round trip and
`json.dumps` writes it back unchanged. `canonical()` maps an alias to its
primary (`GraphPermission.VIEW.canonical() is GraphPermission.READ`) and
returns any other value, unknown ones included, unchanged.

`PERMISSIONS` is the registry: a tuple of `ResourcePermissions(resource_type,
permissions)`, one per resource type sorted by authorization name, each
holding `PermissionDescription(value, description, tier, grantable,
deprecated, alias_of)` entries sorted by value. `tier` is a plain string
(`"public"`, `"permissionOnly"` or `"notGrantable"`), since a newer server may
add tiers; `alias_of` is `None` except on an alias. Both record types are
frozen dataclasses from the bundled runtime, importable from `permissions`.
A grant picker offers the grantable, current permissions:

```python
from weather_client.permissions import PERMISSIONS

offered = [p for resource in PERMISSIONS for p in resource.permissions
           if p.grantable and not p.deprecated]
```

Internal permissions never appear: not as members, not in `PERMISSIONS`, not
in any documentation. Two permissions of one resource that Python names alike
(`read` and `READ`), or a model named `permissions`, are diagnosed.

## Response streams

An `output stream Event` method opens a `ResponseStream[Event]` on the synchronous
client or an `AsyncResponseStream[Event]` on its asynchronous counterpart.
Always close the stream, including when abandoning it before iteration:

```python
with client.watch() as events:
    print(events.metadata.status)
    for event in events:
        print(event)
```

```python
async with await async_client.watch() as events:
    async for event in events:
        print(event)
```

Use `close()` or `await aclose()` for explicit cleanup. An asynchronous task's
cancellation interrupts its pending read. Pass `cancellation=threading.Event()`
to synchronous calls or `cancellation=asyncio.Event()` to asynchronous calls
to cancel an opened stream even before its first read. A set event prevents
credential callbacks and network requests. A stream has one consumer and refuses
concurrent reads. A loop `break` retains the stream until its context exits or
it is explicitly closed.

`timeout` starts at the call and covers per-call transport setup, credentials,
opening retries, every read, and decoding, including
time spent idle between reads. Cancellation and expiry take precedence over
already received items. `max_stream_event_bytes` configures the client frame
and opening error-body limit (default 1 MiB, minimum 256 bytes).
Malformed framing, invalid values, and incomplete termination raise
`StreamProtocolError`. Modeled opening and late errors share their generated
exception types and metadata. Late fields are document values, including
members normally bound to HTTP headers or a payload.

Opening reuses bearer providers, middleware, version headers, and the existing
retry policy. A successful opening is never replayed or reconnected. Iteration
succeeds only after one terminal completion and HTTP body EOF. Unknown union
variants use the model's usual `_unknown` tuple.

Synchronous streams own a demand-driven asynchronous HTTPX transport on a
dedicated thread. They perform no background item reads. This allows cancellation
to interrupt idle IO on both Windows and Linux; cross-thread closure of a
synchronous HTTPX response does not reliably interrupt Linux reads. Closing the
stream joins its thread and closes only its own response and transport.

When configuring a synchronous client with caller-owned `http=`, also provide
`stream_http_factory=lambda: httpx.AsyncClient(...)` for streams. The factory runs
on the stream's thread and must return a fresh transport owned by that stream.
Configure custom TLS, proxy, or transport settings in that factory. A supplied
synchronous pool alone is refused for streaming before credentials or network
activity. Unary calls continue using that pool. Asynchronous streams use the
supplied `httpx.AsyncClient` and close only the response, leaving the caller's
pool and other calls available.

A synchronous factory cannot be forcibly interrupted: the call waits for it to
return, and the deadline is checked only then. If it returns after the
deadline, the stream closes the returned transport and joins its worker before
reporting the timeout, without invoking credentials or sending HTTP.

Streaming requests ask for `Accept-Encoding: identity`. Content-encoded success
responses are explicitly refused: the Python runtime reads raw transport chunks
to bound buffers without coalescing small progressive frames. Ordinary unary
content decoding is unchanged.

## Qualification

Run `python tools/test-python.py` after installing `httpx`,
`mypy`, and `build`.
It checks generated types, shared retry decisions, the runtime policy vectors, wire behavior, the
typed permissions of `tests/fixtures/permissions` (`tests/test_permissions.py`), real HTTP,
wheel construction, and clean installation. Generate, import, and type-check
Leyline separately from its current public-service projection. Record its model
fingerprint and operation coverage using the [shared qualification levels](../clients.md#qualification).
Local package tests do not establish deployed service compatibility,
published SDK packages, or authenticated live workflows.
