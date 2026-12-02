# Publish


Protocol: <code>crucibleJson</code>.

## Authentication

None: this operation takes no credential.

## Request syntax

```http
POST /events HTTP/1.1
Accept: text/event-stream; crucible-stream=1
Content-Type: application/json
Crucible-Version: 1
```

<code>Crucible-Version</code> names the release this page describes. A request without it is served at the release the service chooses for unversioned requests, which may be an older one.

### Request body

```json
{
  "topic": "<string>"
}
```

| Member | Wire location | Type | Required | Default | Constraints | Description |
|---|---|---|---|---|---|---|
| <code>topic</code> | <code>body: topic</code> | <code>string</code> | Yes | — | length: <code>{&quot;max&quot;:64,&quot;min&quot;:1}</code> |  |

## Response syntax

```http
HTTP/1.1 200
Cache-Control: no-store
Content-Type: text/event-stream; charset=utf-8; crucible-stream=1
```

Response cardinality is **stream**. Each <code>message</code> event carries one [Progress](../shapes/Progress.md) value as JSON over Server-Sent Events (SSE), profile <code>crucible-json-sse/1</code>.

A stream ends with exactly one <code>crucible.complete</code> event (`{}`) or <code>crucible.error</code> event (`type`, `status`, `error`), followed by EOF. EOF without a terminal event means the stream was interrupted.

The service request deadline continues after opening. Cancel the request or close the SDK stream to stop reading. Cancellation at the client does not guarantee that remote work has stopped. After opening, clients do not reconnect or replay the request.

## Opening errors

Before the stream opens, failures use the ordinary HTTP status, headers, and error body.

| Error | Code | HTTP status | Fault | Retryable | Description |
|---|---|---|---|---|---|
| [ValidationError](../shapes/ValidationError.md) | <code>ValidationError</code> | 400 | client | No |  |
| [WorkFailed](../shapes/WorkFailed.md) | <code>WorkFailed</code> | 503 | server | No |  |

An error response names its code in the <code>X-Crucible-Error</code> header and in its JSON body.

## Late stream errors

After opening, the HTTP status stays fixed. The `crucible.error` envelope gives the failure's `type` and `status`. Its `error` object carries all modeled fields as JSON, including members that an opening error binds to headers or a payload. An unmodeled failure can also end the stream.

| Type | Status |
|---|---|
| [ValidationError](../shapes/ValidationError.md) | 400 |
| [WorkFailed](../shapes/WorkFailed.md) | 503 |

## Idempotency and retries

Readonly: false. Idempotent: false.

## Generated sample

Generated from the model's types and constraints, not written by the API's authors. Nothing beyond those constraints was checked, so the service may still refuse a value (a query its parser rejects, an id that does not exist).

Request:

```http
POST /events HTTP/1.1
Accept: text/event-stream; crucible-stream=1
Content-Type: application/json

{
  "topic": "topic"
}
```

Response stream:

```http
HTTP/1.1 200
Cache-Control: no-store
Content-Type: text/event-stream; charset=utf-8; crucible-stream=1

event: message
data: {"update":{"text":"text"}}

event: crucible.complete
data: {}

```
