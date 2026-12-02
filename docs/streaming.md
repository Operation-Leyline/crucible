# Response streams

`output stream Event` returns a typed sequence through the usual authentication,
input validation, permissions, exception rules, and middleware. The model
records a sequence independently of its transport. The first transport is JSON
over SSE, consumed through native SDK iterators or Fetch.

## Model and server

```cru
anonymous operation Watch {
    http GET "/events"
    output stream Progress
}

union Progress {
    update: Update
    ready: string
}

structure Update {
    text: string
}
```

List `Watch` in the service's operations as usual. POST can combine a normal
`input { ... }` with a streamed output. The item root must currently be a named
structure or union. Error declarations describe terminal failures and cannot
be item roots. Request streams, pagination on a stream, HEAD, and
success statuses 204/205 are diagnosed. Application event kinds belong in a
union; transport controls stay out of the model.

The generated Rust operation trait returns `Result<EventStream<Progress>>`.
Use `EventStream::from_try_stream(source)`, where `source` implements
`futures_core::Stream<Item = Result<Progress>> + Send + 'static`; `Sync` is
unnecessary. Return an error before opening for an ordinary HTTP failure;
yield an error after opening for a terminal stream failure. Generated item
validators run before each item is disclosed.

Discharge handler permission obligations before returning `EventStream`.
Opening checks run before the lazy producer is polled; deferring them until
completion could disclose unauthorized items. Per-item authorization belongs
in service-owned checks inside the producer.

Crucible pulls values as the body is consumed, without collecting the sequence
or creating an unbounded queue. A service bridging a push producer must choose
its own bounded channel and overflow policy. Dropping the response drops its
source, even if never consumed. Detached tasks must arrange their own
cancellation through ownership or channel closure.

## Historical API releases

The Rust HTTP server serves the requested release's route and decodes its
input before calling the current handler. The same version header selects
the stream item and error shapes. A stream added in a newer release is also
available on older projections. To remove a stream while serving older
releases, declare `remove operation` and implement its legacy handler with
the older release's `Result<EventStream<Item>>` signature.

Stream items follow the usual directional output compatibility rules. An
optional field appended to an item structure is additive. Removing an
existing field or widening its allowed values can break older readers.
Adding a union variant can deliver an unknown tag to those readers. Removing
an output-only variant is safe on the wire and can still break generated SDK
source. The wire and SDK checks both apply when a release is projected.

Use a migration to rename fields or variants and to declare typed
`reshape` or `retype` hooks where needed. An added stream union variant
can use `add Event.progress downgrade ready` when its payload fits the
older variant. The downgrade changes the tag and retains the payload.
Adding a modeled error to a stream operation needs its own
`add Watch.errors NewError downgrade OldError { message <- detail }`
step. The same mapping applies to an HTTP opening failure and an SSE
terminal error. Removing an error narrows the wire outcomes and can change
the SDK error type. The existing migration limits for changes inside error
structures apply to streams as well.

The server validates each current item, applies the downgrade chain as the
body pulls it, then validates and encodes it for the requested release. An
async migration hook uses the same request context and total deadline as
the producer. A failed conversion ends the stream with an error frame.
Dropping the body cancels both the producer and any in-flight conversion.
Response cardinality is part of the contract. For a unary-to-stream or
stream-to-unary change, give the new operation a distinct name and keep a
legacy handler if older releases still serve the original operation.

## TypeScript client

```ts
const events = await client.watch({ signal: abortController.signal });
try {
  for await (const event of events) {
    if ("update" in event) render(event.update.text);
  }
} catch (error) {
  // Generated modeled errors can be thrown after items have arrived.
}
```

Opening returns `ResponseStream<Progress>` with HTTP `metadata`; completion is
established during iteration. `break`, `events.cancel()`, abort, deadlines,
and errors release the reader. Each stream has one consumer and refuses
concurrent reads. When consuming manually or storing an opened stream, use
`try { /* consume */ } finally { await events.cancel(); }` to cover abandoning
it before iteration.

Fetch supports bearer credentials, POST inputs, and normal request middleware.
Eligible opening failures use the existing retry policy. After successful
opening, Crucible never reconnects or replays the operation. Resume cursors,
replay storage, acknowledgments, and exactly-once business effects remain
service contracts.

`timeoutMs` covers credentials, opening, and the entire body. Each event has a
default 1 MiB limit; override `maxStreamEventBytes` on the client or call
(minimum 256 bytes). Malformed framing or values and truncation throw
`StreamProtocolError`. Unknown application union variants use the normal
generated union representation.

## Rust client

```rust,ignore
let mut events = client.watch().await?;
println!("HTTP {}", events.metadata().status);
while let Some(event) = events.next().await {
    let event = event?;
    // Handle the generated item or its preserved unknown union variant.
}
```

Generated streaming methods return `ResponseStream<Item, OperationError>`.
It implements `futures_core::Stream` and has an inherent async `next`, so a
consumer can iterate without importing an extension trait. Late failures use
the same generated operation error enum as opening failures. Their fields are
decoded as document values, including members normally bound to headers or a
payload.

Drop the owned stream or call its synchronous, idempotent `cancel()` to stop.
Breaking a loop while retaining the stream keeps it alive until cancellation
or drop. `CallOptions::cancellation` and the total client/call timeout remain
active even before the first poll. They also take precedence over buffered
items. `Config::max_stream_event_bytes` changes the default 1 MiB frame limit;
values below 256 are refused before opening. The same limit bounds buffered
opening-error bodies.

The client reads on consumer demand through bounded channels. It never
reconnects after successful headers, including malformed profiles or a later
connection failure. Success requires `crucible.complete` and body EOF; extra
bytes after a terminal are a decoding failure.

## Python clients

The synchronous method opens a `ResponseStream[Progress]`; the asynchronous
method opens an `AsyncResponseStream[Progress]`. Close either stream even when
abandoning it before iteration:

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

Use `close()` or `await aclose()` for explicit cleanup. Pass
`cancellation=threading.Event()` to a synchronous call or
`cancellation=asyncio.Event()` to an asynchronous call. Task cancellation also
interrupts an asynchronous read. The total `timeout` starts at call entry and
covers transport setup, credentials, retries, decoding, and idle time before or
between reads. Expiry and cancellation take precedence over buffered items.

Synchronous streams own a demand-driven async HTTPX transport and worker thread.
When supplying a caller-owned synchronous `http=`, also supply a
`stream_http_factory` that returns a fresh owned `httpx.AsyncClient`. Cleanup
joins the worker and closes that transport; it does not close the caller's
unary pool. A synchronous factory cannot be forcibly interrupted: if its budget
expires, the returned transport is closed before credentials or HTTP begin.
Asynchronous streams close only their response, retaining the caller's pool.

`max_stream_event_bytes` bounds frames and opening-error bodies (default 1 MiB,
minimum 256). Python requests identity encoding and explicitly refuses encoded
success responses; bounded gzip/deflate decoding remains available for opening
errors. Malformed profiles, invalid values, and JSON depth rejection raise
`StreamProtocolError`. Modeled late errors keep their generated exception types
and document-valued fields. Unknown union variants keep the normal `_unknown`
representation. See the [Python client guide](clients/python.md#response-streams).

## Go client

Generated methods return `(*ResponseStream[*Progress], error)`. Keep the caller
context alive through iteration and always defer `Close`, including before the
first `Next`. Within a function returning `error`:

```go
events, err := client.Watch(ctx, sdk.Unit{})
if err != nil {
    return err
}
defer events.Close()
for events.Next() {
    fmt.Println(events.Value())
}
return events.Err()
```

`Metadata` retains opening HTTP metadata. Only `Next` consumes: it reads one
item on demand. `Value` returns the item the last successful `Next` read, and
`Err` the terminal error (nil after a complete stream); neither advances the
stream. `Close` is idempotent and can interrupt a read from another
goroutine. It releases the response without closing the caller's HTTP client.
Context cancellation and `Config.Timeout` remain active during credentials,
opening, decoding, and idle time between reads, and take precedence over
buffered items. `Config.MaxStreamEventBytes` bounds frames and opening-error
bodies (default 1 MiB, minimum 256).

An unsupported opening media type or stream profile is the call's returned
error, a `*StreamProtocolError`, and no stream is opened. After opening,
malformed framing, invalid values, and incomplete termination end the stream
with a `*StreamProtocolError` reported by `Err`. Modeled late errors retain their generated types and `errors.As` support;
header and payload members decode as document fields. Unknown application union
variants keep `UnknownVariant`. See the [Go client guide](clients/go.md#response-streams).

Both Python and Go reuse normal authentication, middleware, version headers, and
eligible opening retries. They never reconnect or replay after successful
headers, and require exactly one terminal followed by body EOF. Each stream has
one consumer. A loop `break` retains the stream until context-manager exit or
explicit closure.

## C# client

Streaming operations have only an asynchronous opening method, which returns
`ResponseStream<Progress>`. Dispose it even when abandoning it before
enumeration:

```csharp
await using var events = await client.WatchAsync(cancellationToken);
Console.WriteLine(events.Metadata.StatusCode);
await foreach (var value in events) {
    Console.WriteLine(value);
}
```

`Metadata` retains opening HTTP metadata. A loop `break` disposes the
enumerator; `Cancel()` also stops the response. The opening token, an
enumeration token passed through `WithCancellation`, and `ClientConfig.Timeout`
remain active before and between reads, and take precedence over buffered
items. `ClientConfig.MaxStreamEventBytes` bounds frames and opening-error bodies
(default 1 MiB, minimum 256). Malformed profiles and values throw
`StreamProtocolError`; transport failures throw `NetworkError`. Modeled late
errors keep their generated exception types, with header and payload members
decoded as document fields. Like Python and Go, C# reuses authentication,
middleware and eligible opening retries, never replays after successful
headers, and requires one terminal followed by EOF. See the
[C# client guide](clients/csharp.md#response-streams).

## Ruby and PHP clients

Ruby streaming calls open a single-use `Runtime::ResponseStream` that includes
`Enumerable`. The block form closes the connection when the block exits.
Ruby packages with response streams require `json` 2.19.2 or later in the 2.x
series.

```ruby
client.watch do |events|
  events.each { |event| render(event) }
end
```

PHP streaming calls return `Runtime\ResponseStream`, an `IteratorAggregate`
of generated item types. Close it in `finally`, including when abandoning an
opened stream before iteration.

```php
$events = $client->watch();
try {
    foreach ($events as $event) render($event);
} finally {
    $events->close();
}
```

Both streams own their response and expose its opening HTTP metadata. The
client timeout covers opening and iteration, and the operation's cancellation
token remains active throughout the stream. PHP observes deadline expiry when
opening or advancing the iterator. An idle PHP stream can stay connected past
its deadline. Close it explicitly if you stop reading. Set
`max_stream_event_bytes:` in Ruby or `maxStreamEventBytes` in PHP to change
the 1 MiB ceiling for physical frames and opening error bodies. The minimum is
256 bytes.

Normal authentication, middleware, and eligible opening retries apply. Calls
never replay after successful headers. Modeled failures retain their generated
types, including late errors whose members arrive as document fields.
Malformed frames, invalid values, or incomplete termination raise
`StreamProtocolError`.

Ruby and PHP request identity encoding for streams. Their generators reject
streaming operations that bind an input member to `Accept-Encoding`.

## Java and Kotlin clients

Java's blocking method opens an `AutoCloseable` iterator. Its `Async`
counterpart returns a `CompletableFuture<ResponseStream<Progress>>` that
completes when the stream opens. Use try-with-resources to release the
response even when you stop reading early or skip iteration.

```java
try (var events = client.watch()) {
    System.out.println(events.metadata().status());
    while (events.hasNext()) {
        System.out.println(events.next());
    }
}
```

Kotlin's suspending method opens an `AutoCloseable` with one `Flow` consumer.
Keep the opening coroutine's scope alive until you finish reading. Use
`use` to release a response even when you skip collection. A short-circuiting
collector such as `take(1)` or coroutine cancellation also releases the
response.

```kotlin
client.watch().use { events ->
    println(events.metadata.status)
    events.items.collect { println(it) }
}
```

The total `ClientConfig.timeout` stays active through opening, iteration and
idle time. Cancel Java's opening future before the response arrives or call
`close()` on an opened stream to interrupt it. Keep Java request inputs unchanged
until their opening futures complete. Both clients keep opening HTTP
metadata, reuse eligible retries before successful headers, and require one
terminal event followed by EOF. Before request middleware runs, the clients set
`Accept: text/event-stream` and `Accept-Encoding: identity` unless the operation
supplies those headers through bound request members. Middleware can sign or
change the resulting headers.
`maxStreamEventBytes` bounds each frame and
the opening error body (default 1 MiB, minimum 256 bytes). When a frame ends
with CR exactly at the byte limit, the reader waits for the next byte or EOF
so it can count a following LF before delivering the item. Opening errors
may use gzip or deflate. Malformed framing, invalid values and missing terminals
throw `StreamProtocolError`. Modeled opening and terminal failures keep their
generated exception types.

Kotlin bounds the bytes exposed by its HTTP engine. Engines that expand an
HTTP response before exposing it deliver the expanded bytes to the SDK.
Wire-byte limits apply when the engine exposes the encoded body.
Ktor's JavaScript Fetch engine supplies expanded opening error bodies, including
for OPTIONS responses that still carry the original `Content-Encoding` header.

<<<<<<< HEAD
## C and C++ clients

In C, the operation opens a stream and fills a result with HTTP metadata or an
opening API error. The operation-specific next function fills an independently
owned result. This example uses `Watch` in an SDK generated with the prefix
`prefix`.

```c
prefix_stream *events = NULL;
prefix_result opening = {0};
prefix_error error = {0};
prefix_status status = prefix_operations_watch(client, NULL, NULL, NULL, &events, &opening, &error);
/* Inspect opening here if status is prefix_service_error. */
prefix_result_free(&opening);
if (status == prefix_ok) {
    prefix_operations_watch_result item = {0};
    bool has_item;
    do {
        status = prefix_operations_watch_next(events, &has_item, &item, &error);
        /* Handle item.value, or read a modeled late error from item.base. */
        prefix_operations_watch_result_free(&item);
    } while (status == prefix_ok && has_item);
}
prefix_stream_free(events);
```

C++ methods open the response synchronously. The call throws a modeled
opening error or returns a move-only `ResponseStream<T>`. During consumption,
`next()` returns a `std::optional<T>` or throws a modeled late error.
Handle exceptions around both calls. `metadata()` provides the opening HTTP
status and headers.

```cpp
auto events = client.watch(stop_source.get_token());
while (auto event = events.next()) {
    // Consume the generated event.
}
```

Free the C stream or destroy the C++ stream when leaving the loop early or
abandoning it before the first read. C++ also offers `cancel()`. C polls the
call's cancellation callback and C++ observes its stop token during opening and
reads, before returning buffered items. Use explicit cleanup to close an idle
stream immediately. The call timeout includes time spent between reads.

Both clients use libcurl on Linux and Windows. They apply the usual credentials
and middleware and retry eligible opening failures. Streaming requests use
`Accept: text/event-stream` by default and preserve a populated modeled
`Accept` binding after middleware runs. Successful HTTP headers end retry
eligibility. The frame and opening error body limit defaults to 1 MiB.
Set `max_event_bytes` in the per-call `prefix_stream_options` or
`runtime::StreamOptions` to override it, with a minimum of 256 bytes.
The built-in transports also cap opening headers at 64 KiB and 256 lines.
Malformed profiles, invalid values, and EOF without a terminal produce
`prefix_stream_protocol` in C and `StreamProtocolError` in C++. A complete
terminal followed by HTTP EOF ends iteration. Unknown application union variants
use the SDK's ordinary unknown variant representation.
=======
## R client

A streaming method opens the HTTP response and returns a single-consumer R
iterator. Call `stream$next_item()` for a typed item and `stream$close()` to
release the response when you stop early. `stream$metadata` holds the opening
status, headers, and request ID. A successful terminal followed by EOF returns
`NULL`. Modeled late errors use the usual generated R condition classes.

`client_config(timeout = ..., max_stream_event_bytes = ...)` sets the total
deadline and the size limit for each frame and opening error body. Streams
reuse request middleware, authentication, and eligible opening retries.
Pass a token created by `cancellation_token()` as `cancellation` when you open
the stream. Call `token$cancel()` to cancel the live response.
Successful opening ends the retry phase. See the [R client guide](clients/r.md#response-streams).
>>>>>>> ff44a38e (feat(r): support typed response streams)

## Wire contract

Successful responses use `Content-Type: text/event-stream; charset=utf-8;
crucible-stream=1` and `Cache-Control: no-store`. The media parameter identifies
profile 1 without requiring a browser to expose a custom response header.
Normal service CORS configuration still applies.

| SSE event | JSON data | Meaning |
|---|---|---|
| `message` (also the default) | One item in normal Crucible JSON | Application value |
| `crucible.complete` | `{}` | Successful termination |
| `crucible.error` | `{"type":"WorkFailed","status":503,"error":{"message":"step failed"}}` | Terminal failure |

Exactly one terminal event ends the sequence, followed by body EOF. EOF without
a terminal is interruption. Duplicate terminals, data after completion, and
unknown controls fail explicitly. Comments are heartbeats. `id` and `retry`
do not enable reconnection. Standard [SSE framing](https://html.spec.whatwg.org/multipage/server-sent-events.html)
supports UTF-8, LF/CRLF/CR, multiline data, and arbitrary chunk boundaries.

Declared errors retain their generated identity and fields. Unknown failures
and producer panics become sanitized internal failures. A late error cannot
change the opening HTTP status; its envelope carries the modeled failure
status. Error fields are document values: header and payload bindings do not
move fields out of the terminal envelope. Normal output logging never collects
the event sequence.

## Lifetime and hosting

`Builder::stream_options(StreamOptions { ... })` controls server event size
(default 1 MiB), heartbeat interval (15 seconds), and application idle timeout
(disabled). Intervals must be positive. The total request deadline remains
active after opening; heartbeats reset neither it nor application idle time.

Existing `before`/`after` and `complete` hooks observe opening.
`stream_complete` observes termination or drop exactly once, with
`StreamCompletion`: `Completed`, `Failed`, or `Cancelled`, item count, and byte
count. It runs synchronously under the request context and tracing scope and
cannot rewrite headers or await during drop. Counts describe production by
Crucible, not receipt by the peer. Metrics and service logs record terminal
outcome and duration; typed and async convenience adapters forward this hook.

Custom protocols opt in with `supports_server_stream`, open their response
using `Job::stream_body`, and encode items, terminals, and optional heartbeats
through the `Protocol` hooks. They share the runtime's ownership and lifetime
handling; a protocol does not take over authentication or operation dispatch.

HTTP streams directly. For Lambda select `Host::LambdaStreaming`,
`host::lambda_streaming(service)`, or set
`CRUCIBLE_LAMBDA_RESPONSE_MODE=streaming` with `host::run`. Also configure the
AWS integration for streaming. This uses the AWS Rust runtime's response
encoder and retains Crucible's hardened HTTP event normalization. Function
URLs and API Gateway REST integrations are supported; HTTP API, ALB, and
direct-invoke envelopes are refused. Buffered Lambda refuses streaming
operations before calling the handler. Local
`host::lambda_streaming_event_json_with` tests do not establish deployed AWS
delivery or proxy flush behavior.

Configure proxy buffering and integration timeouts for progressive delivery.
Middleware that collects an entire body defeats streaming; opening middleware
cannot consume the deferred source before the pipeline finishes. The standard
idempotency interceptor refuses tokened streams because its replay store holds
single responses. Keep transactional business deduplication in the service.

### Opt-in deployed AWS qualification

`tools/test-streaming-cloud.py` creates a temporary Lambda function, an
`AWS_IAM` Function URL in `RESPONSE_STREAM` mode, and a Regional REST API with
IAM authorization. Its Lambda proxy integrations use `responseTransferMode:
STREAM` and the `2021-11-15/.../response-streaming-invocations` URI. HTTP APIs
are not a replacement for this REST integration. See AWS's
[Lambda streaming configuration](https://docs.aws.amazon.com/lambda/latest/dg/config-rs-invoke-furls.html)
and [REST streaming integration configuration](https://docs.aws.amazon.com/apigateway/latest/developerguide/response-streaming-lambda-configure.html).

This test supports the commercial `aws` partition and rejects other partitions
before creating resources. Running it requires Docker, `boto3` in your Python
environment, and authorization to create temporary AWS resources. Use an
artifact directory outside the checkout and an explicit profile, region,
account, and principal:

```sh
python tools/build-streaming-cloud.py --artifacts /absolute/path/cloud-smoke
python tools/test-streaming-cloud.py \
  --profile YOUR_PROFILE --region us-east-1 \
  --account YOUR_ACCOUNT_ID --principal arn:aws:iam::YOUR_ACCOUNT_ID:user/YOUR_USER \
  --bootstrap-zip /absolute/path/cloud-smoke/bootstrap.zip \
  --report-dir /absolute/path/cloud-smoke
```

The build uses a pinned official Linux Rust image, one Cargo job, isolated
container-local Cargo caches, and a musl executable with an executable zip
entry. It installs no host toolchains.
The container uses the invoking UID/GID on Linux to preserve artifact ownership;
Windows Docker Desktop uses its host ACL mapping. Build metadata's
`partial_source_sha256` covers only the fixture, lockfile, and host source; it is
a focused identity receipt, not a complete compiler-input manifest.
Older build records used `source_sha256` for the same partial set. Preserve
those records as written and interpret that legacy field as partial too.
The fixture uses the ordinary generated operation traits and
`host::lambda_streaming`; no service-specific behavior is
added to the framework. Its execution role can write only its own log group.
It has no business-data permissions.

Both endpoints test GET and POST, an immediate first item and delayed second
item arriving before the terminal and EOF, zero items, a modeled late error,
profile and request-id headers,
deadline failure, and closing the actual client socket after the first item.
A unary request verifies ordinary output through the same streaming host.
Requests are signed with botocore SigV4. The receipt records timings and
nonce-correlated producer drop and terminal logs without credentials or signed
headers. Unique tagged resources are recorded before and after creation,
cleaned in `finally`, and checked for absence. Recovery retries reads for up to
35 seconds after a creation attempt so one stale read cannot silently skip a
resource. Each intended resource must be deleted with verified absence or
explicitly verified absent. The final receipt is `passed` only after successful
HTTP, lifecycle-log, and resource cleanup checks; all checks also run under
optimized Python. If interrupted outside normal
Python cleanup, use the receipt's names and ownership tags to recover resources.
Never run this opt-in cloud test in ordinary credential-free CI.

The fixture-specific frame and payload oracle has credential-free regression
coverage in `python -m unittest discover -s tools -p test_streaming_cloud.py`.
These tests execute the runner's actual request parser with a fake socket and
clock; they do not import the AWS SDK or create an AWS session. The existing
Rust CI gate's Python unittest discovery includes them.

Client cancellation is a transport observation, not proof that remote work has
stopped. AWS documents that
[a disconnected streaming client does not stop Lambda](https://docs.aws.amazon.com/lambda/latest/dg/configuration-response-streaming.html).
The fixture therefore enforces a five-second Crucible request budget inside a
fifteen-second Lambda timeout, and checks producer drop and terminal logs before
cleanup. The receipt's `disconnect_propagated_before_budget` field is a
conservative early-drop classifier: it is true only for a producer drop below
four seconds. That threshold is distinct from the five-second deadline; false
can include a drop between four and five seconds and does not prove the absence
of cancellation. Consult the actual drop time and lifecycle outcome.
Set application deadlines below the Lambda hard timeout even when
clients cancel promptly.

## Current support

Rust servers, Rust clients, TypeScript web/Node clients, Python sync/async clients,
<<<<<<< HEAD
Go, C#, Ruby, PHP, Java, Kotlin, C, and C++ clients implement profile 1.
Other clients diagnose `server-streaming`
=======
and Go, C#, Ruby, PHP, Java, Kotlin, and R clients implement profile 1. Other clients diagnose `server-streaming`
>>>>>>> ff44a38e (feat(r): support typed response streams)
instead of emitting a unary API. OpenAPI includes
SSE and `x-crucible-stream` item and control metadata. Static API references
and the local Explorer support profile 1. MCP and direct invocation still
refuse streams. Changing response cardinality is a breaking change in the
compatibility guard.

[Backlog #389](https://github.com/Operation-Leyline/crucible/issues/389) tracks
client parity and the remaining tooling and host qualification.

`python tools/test-rust-streaming.py` builds an independent generated Cargo SDK consumer over native HTTP and shared profile vectors.

`python tools/test-native-streaming.py python` qualifies separately installed
Python wheels with and without error documentation. The `go` variant qualifies
separate consumer modules. Both exercise native TCP profiles and the actual Rust
HTTP fixture, including held LF/CRLF/CR delivery, GET/POST, opening retries,
typed late errors, cancellation, deadlines, and producer release before fixture
cleanup. These local checks do not establish deployed AWS or proxy behavior.

`python tools/test-csharp-streaming.py` packs separate NuGet SDKs with and
without error documentation and runs the same native TCP and Rust HTTP checks
from independent .NET 8 consumers, then compiles the generated README snippets
against the installed packages. `python tools/test-csharp.py` runs it as part of
the normal C# gate.

`python tools/test-java.py` and `python tools/test-kotlin.py` qualify separately
installed SDKs over loopback HTTP. They exercise the shared profile vectors,
typed GET/POST streams, bounded compressed opening errors, opening retries,
modeled terminal errors, deadlines, cancellation and connection release.

<<<<<<< HEAD
`python tools/test-c.py` and `python tools/test-cpp.py` build independent
installed-package consumers against the shared profile vectors and Rust HTTP
fixture. Both commands also compile generated GET and POST stream examples.
=======
`python tools/test-r.py` qualifies installed R packages against the shared
profile vectors and native Rust HTTP fixture, including progressive delivery,
cancellation, and producer release.
>>>>>>> ff44a38e (feat(r): support typed response streams)

`bash tools/test-ts.sh` covers parser behavior and generated TypeScript-to-Rust
HTTP calls. `python tools/test-consumers.py` covers stable service consumers.

## Browser qualification

The optional browser harness generates and compiles the TypeScript SDK as ESM,
then uses native browser Fetch against the Rust HTTP fixture. It checks actual
cross-origin preflight and exposed request IDs, progressive GET/POST delivery,
typed errors, cancellation, producer drop, total deadlines, and unary calls.
A local raw HTTP fixture checks malformed framing, UTF-8 and JSON, terminal
rules, unknown application variants, byte bounds, and absence of replay.
Neither path substitutes `fetch` or disables browser web security.

Install Node/npm, Rust, Python 3.11 or later, and the optional browser dependency:

```sh
python -m pip install -r tools/requirements-browser.txt
python -m playwright install chromium
python tools/test-streaming-browser.py --report target/browser-streaming.json
```

Use `--channel chrome` or `--channel msedge` to test an already installed
browser in an ephemeral profile. Repeat the flag to test multiple builds;
Chrome and Edge are both Chromium, so this does not establish cross-engine
coverage. The report records each actual browser version and completed checks.
CI runs bundled Chromium when the TypeScript qualification gate is selected.

The harness builds its CLI and Rust fixture by default. `CRUCIBLE_BIN` and
`CRUCIBLE_STREAMING_BIN` can select already built binaries; `TSC` can select a
TypeScript compiler executable instead of the pinned npm invocation. Set a
private `CARGO_TARGET_DIR` and a low `CARGO_BUILD_JOBS` on a shared machine.
The Rust fixture enables its single-origin CORS middleware and observation
endpoint only when `CRUCIBLE_BROWSER_ORIGIN` is set by this harness. The model's
operations are public: the custom-header check proves request middleware
delivery, not modeled authentication. These local checks do not establish
deployed AWS flushing or support in the other generated client languages.
