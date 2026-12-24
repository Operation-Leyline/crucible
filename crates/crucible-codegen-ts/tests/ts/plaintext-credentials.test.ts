import assert from "node:assert/strict";
import { createServer } from "node:http";
import { test } from "node:test";
import { StreamsClient } from "./generated-streams/src/index.js";
import { NetworkError, ServiceError, WeatherClient } from "./generated/src/index.js";
import type { ClientConfig, Middleware } from "./generated/src/index.js";

const quick = { baseDelayMs: 0 };

/** Pings through a fetch that records each request and answers with the next status. */
async function ping(config: ClientConfig, statuses: number[] = [200]): Promise<{ sent: Request[]; error: unknown }> {
  const sent: Request[] = [];
  const client = new WeatherClient({ retry: quick, ...config, fetch: async request => {
    sent.push(request);
    return new Response("{}", { status: statuses[sent.length - 1] ?? 200 });
  } });
  return { sent, error: await client.ping().then(() => undefined, error => error) };
}

function refused(error: unknown, address: string): void {
  assert.ok(error instanceof TypeError, `expected a refusal, got ${error}`);
  assert.ok(!(error instanceof NetworkError));
  assert.equal(error.message, `refusing to send credentials over an unencrypted connection to ${address}: use https, or set allowPlaintextCredentials`);
}

const to = (origin: string): Middleware => (request, next) => next(new Request(new URL(new URL(request.url).pathname, origin), request));

test("a credential never goes over plain http to another machine", async () => {
  for (const [endpoint, named] of [
    ["http://api.example", "http://api.example"],
    ["http://API.example:8080/prod", "http://api.example:8080"],
    ["http://localhost.example.com", "http://localhost.example.com"],
    ["http://127.0.0.1.example.com", "http://127.0.0.1.example.com"],
    ["http://notlocalhost", "http://notlocalhost"],
    ["http://128.0.0.1", "http://128.0.0.1"],
    ["http://10.127.0.1", "http://10.127.0.1"],
    ["http://0.0.0.0", "http://0.0.0.0"],
    ["http://[::2]", "http://[::2]"],
  ]) {
    for (const credential of [
      { token: "secret-token" },
      { token: async () => "secret-token" },
      { headers: { Authorization: "Basic secret" } },
    ]) {
      const { sent, error } = await ping({ endpoint, ...credential });
      refused(error, named);
      assert.equal(sent.length, 0);
    }
  }
});

test("a credential reaches this machine unencrypted and any machine encrypted", async () => {
  for (const endpoint of [
    "http://localhost:3000", "http://LOCALHOST", "http://api.localhost", "http://127.0.0.1:3000",
    "http://127.255.255.254", "http://127.1", "http://[::1]:3000", "https://api.example",
  ]) {
    const { sent, error } = await ping({ endpoint, token: "token-1" });
    assert.equal(error, undefined, endpoint);
    assert.equal(sent[0].headers.get("authorization"), "Bearer token-1");
  }
});

test("plain http stays open without a credential, for other headers set by hand, and when allowed", async () => {
  const endpoint = "http://api.example";
  for (const [config, header, value] of [
    [{}, "authorization", null],
    [{ token: () => undefined }, "authorization", null],
    [{ headers: { "x-api-key": "key" } }, "x-api-key", "key"],
    [{ token: "token-1", allowPlaintextCredentials: true }, "authorization", "Bearer token-1"],
  ] as const) {
    const { sent, error } = await ping({ endpoint, ...config });
    assert.equal(error, undefined);
    assert.equal(sent[0].headers.get(header), value);
  }
});

test("the address and credentials are checked after middleware, on every attempt", async () => {
  const secret = { endpoint: "https://api.example", token: "secret-token" };
  const moved: Middleware = (request, next) => {
    const headers = new Headers(request.headers);
    headers.set("x-api-key", headers.get("authorization")!);
    headers.delete("authorization");
    return next(new Request(request, { headers }));
  };
  for (const [config, address] of [
    [{ ...secret, middleware: [to("http://other.example")] }, "http://other.example"],
    [{ ...secret, endpoint: "http://api.example", middleware: [moved] }, "http://api.example"],
  ] as const) {
    const { sent, error } = await ping(config);
    refused(error, address);
    assert.equal(sent.length, 0);
  }
  const { error } = await ping({ ...secret, endpoint: "http://api.example", middleware: [to("https://api.example")] });
  assert.equal(error, undefined);

  // The first attempt is encrypted and fails; the retry would not be.
  let attempts = 0;
  const later: Middleware = (request, next) => ++attempts > 1 ? to("http://api.example")(request, next) : next(request);
  const retried = await ping({ ...secret, middleware: [later] }, [503]);
  refused(retried.error, "http://api.example");
  assert.equal(retried.sent.length, 1);
  assert.equal(attempts, 2);
});

test("a stream is refused before it opens", async () => {
  let calls = 0;
  const client = new StreamsClient({ endpoint: "http://api.example", headers: { authorization: "Bearer secret" }, fetch: async () => { calls++; return new Response(); } });
  refused(await client.watch().then(() => undefined, error => error), "http://api.example");
  assert.equal(calls, 0);
});

test("a redirect is returned, not followed with the credential", async () => {
  let redirected = 0;
  const target = createServer((_request, response) => { redirected++; response.end("{}"); });
  const source = createServer((_request, response) => {
    const address = target.address() as { port: number };
    response.writeHead(307, { location: `http://127.0.0.1:${address.port}/` }).end();
  });
  const servers = [target, source];
  for (const server of servers) await new Promise<void>(resolve => { server.listen(0, "127.0.0.1", resolve); });
  try {
    const { port } = source.address() as { port: number };
    const client = new WeatherClient({ endpoint: `http://127.0.0.1:${port}`, token: "token-1", retry: false });
    await assert.rejects(client.ping(), error => error instanceof ServiceError && error.$metadata.status === 307);
    assert.equal(redirected, 0);
  } finally {
    for (const server of servers) {
      server.closeAllConnections();
      await new Promise<void>(resolve => { server.close(() => resolve()); });
    }
  }
});
