import assert from "node:assert/strict";
import { createServer } from "node:http";
import { test } from "node:test";
import { Conflict, HiddenRetry, WritesClient } from "./generated-retryable-reasons/src/index.js";

test("the generated client retries only transient 409 reasons and preserves request bytes", async () => {
  const bodies: string[] = [];
  const arrived: number[] = [];
  let reason = "";
  let errorStatus = 409;
  let malformed = false;
  let succeedOn = 0;
  let retryAfter = "0.04";
  const server = createServer(async (request, response) => {
    let body = "";
    for await (const chunk of request as AsyncIterable<Uint8Array>) {
      body += new TextDecoder().decode(chunk);
    }
    bodies.push(body);
    arrived.push(performance.now());
    if (bodies.length === succeedOn) {
      response.writeHead(200, {"content-type": "application/json"}).end('{"value":"saved"}');
    } else {
      response.writeHead(errorStatus, {"content-type": "application/json", "retry-after": retryAfter})
        .end(JSON.stringify({reason, attempt: malformed ? "bad" : undefined}));
    }
  });
  await new Promise<void>(resolve => server.listen(0, "127.0.0.1", resolve));
  const address = server.address();
  assert(address !== null && typeof address !== "string");
  const random = Math.random;
  const setTimeoutOriginal = globalThis.setTimeout;
  const delays: number[] = [];
  Math.random = () => 0.5;
  globalThis.setTimeout = (...args: Parameters<typeof setTimeout>) => {
    if (args[1] !== undefined) delays.push(args[1]);
    return setTimeoutOriginal(...args);
  };
  try {
    const client = new WritesClient({
      endpoint: `http://127.0.0.1:${address.port}`,
      retry: {maxAttempts: 3, baseDelayMs: 40, maxDelayMs: 40},
      timeoutMs: 2000,
    });
    for (const [transient, clientToken] of [
      ["concurrentModification", undefined],
      ["writeOutcomeUnknown", "explicit"],
    ] as const) {
      reason = transient;
      succeedOn = 2;
      bodies.length = arrived.length = delays.length = 0;
      assert.equal((await client.write({value: "write", clientToken})).value, "saved");
      assert.equal(bodies.length, 2);
      assert.equal(bodies[1], bodies[0]);
      const token: unknown = JSON.parse(bodies[0]).clientToken;
      assert(typeof token === "string" && token.length > 0);
      if (clientToken !== undefined) assert.equal(token, clientToken);
      assert(delays.includes(60), "expected a 40ms floor plus exactly 20ms jitter");
      assert(arrived[1] - arrived[0] >= 53, "expected the delay on the wire");
    }
    reason = "concurrentModification";
    malformed = true;
    bodies.length = arrived.length = 0;
    assert.equal((await client.write({value: "write"})).value, "saved");
    assert.equal(bodies.length, 2);
    assert.equal(bodies[0], bodies[1]);
    malformed = false;

    succeedOn = 0;
    for (const [value, attempts] of [
      ["organizationSuspended", 1],
      ["versionMismatch", 1],
      ["invalidState", 1],
      ["futureReason", 1],
      ["writeOutcomeUnknown", 3],
    ] as const) {
      reason = value;
      bodies.length = arrived.length = 0;
      await assert.rejects(client.write({value: "write"}), error =>
        error instanceof Conflict && error.reason === value &&
        (error.$retryable !== undefined) === (attempts > 1));
      assert.equal(bodies.length, attempts);
      assert(bodies.every(body => body === bodies[0]));
    }
    bodies.length = arrived.length = 0;
    errorStatus = 503;
    reason = "internal";
    await assert.rejects(client.write({value: "write"}), error =>
      error instanceof HiddenRetry && error.$retryable === undefined);
    assert.equal(bodies.length, 1);

    errorStatus = 409;
    reason = "writeOutcomeUnknown";
    retryAfter = "120";
    bodies.length = arrived.length = 0;
    await assert.rejects(client.write({value: "write"}, {timeoutMs: 300}),
      error => error instanceof Error && error.name === "TimeoutError");
    assert.equal(bodies.length, 1);
  } finally {
    Math.random = random;
    globalThis.setTimeout = setTimeoutOriginal;
    server.closeAllConnections();
    await new Promise<void>((resolve, reject) => server.close(error => error ? reject(error) : resolve()));
  }
});
