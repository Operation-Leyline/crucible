import { test } from "node:test";
import assert from "node:assert/strict";
import { ChannelError, connectRunnerChannel } from "./generated-channels/src/index.js";
import { Decimal, connectMetricsChannel, stringifyJson } from "./generated-channel-constraints/src/index.js";
import type { Metrics } from "./generated-channel-constraints/src/index.js";
import { channelBigInteger, fromWire, parseJson, toWire } from "./generated-channels/src/runtime.js";

const endpoint = "https://runner.example";
const protocol = "crucible.json.v1";

class Socket extends EventTarget {
  static readonly OPEN = 1;
  static readonly CLOSING = 2;
  static readonly sockets: Socket[] = [];
  static selectedProtocol = protocol;
  static waitForSend?: (message: string) => void;
  readyState = 0;
  bufferedAmount = 0;
  readonly protocol = Socket.selectedProtocol;
  readonly sent: string[] = [];

  constructor(readonly url: URL, readonly protocols: string[]) {
    super();
    Socket.sockets.push(this);
    queueMicrotask(() => {
      if (this.readyState !== 0) return;
      this.readyState = Socket.OPEN;
      this.dispatchEvent(new Event("open"));
    });
  }

  send(message: string) {
    this.sent.push(message);
    Socket.waitForSend?.(message);
  }

  receive(data: string | Uint8Array) {
    this.dispatchEvent(new MessageEvent("message", { data }));
  }

  close() {
    this.readyState = 3;
    this.dispatchEvent(Object.assign(new Event("close"), { code: 1000 }));
  }
}

async function fake(run: () => Promise<void>) {
  const real = globalThis.WebSocket;
  globalThis.WebSocket = Socket as unknown as typeof WebSocket;
  try {
    await run();
  } finally {
    globalThis.WebSocket = real;
    Socket.sockets.length = 0;
    Socket.selectedProtocol = protocol;
    Socket.waitForSend = undefined;
  }
}

test("channels validate both directions and preserve a future server variant", () => fake(async () => {
  const channel = await connectRunnerChannel({ endpoint, token: "token-1", reconnect: false });
  try {
    const socket = Socket.sockets[0];
    assert.equal(socket.url.href, "wss://runner.example/runner/socket");
    assert.deepEqual(socket.protocols, [protocol, "crucible.bearer.dG9rZW4tMQ"]);
    channel.send({ hello: { name: "runner" } });
    assert.deepEqual(socket.sent, ['{"hello":{"name":"runner"}}']);
    assert.throws(() => channel.send({ hello: { name: "" } }), /client model/);
    assert.throws(() => channel.send({ keepalive: "é".repeat(65_536) }), /128 KiB/);
    const events = channel.events();
    for (const text of ['{"offer":""}', '{"offer":"a","offer":"b"}', '{"offer":null}', "broken", new Uint8Array([1])]) {
      socket.receive(text);
      const event = (await events.next()).value;
      assert.equal(event?.kind, "invalid");
      assert.equal(event?.error.kind, "invalid");
    }
    socket.receive(JSON.stringify({ cancel: "é".repeat(65_536) }));
    const tooLarge = (await events.next()).value;
    assert.equal(tooLarge?.kind, "invalid");
    assert.equal(tooLarge?.error.kind, "tooLarge");
    socket.receive('{"future":9007199254740993}');
    assert.deepEqual((await events.next()).value, {
      kind: "message", message: { $unknown: { name: "future", json: "9007199254740993" } },
    });
    socket.receive('{"offer":"job"}');
    assert.deepEqual((await events.next()).value, { kind: "message", message: { offer: "job" } });
  } finally {
    channel.close();
  }
}));

test("reconnect requests fresh credentials and the typed heartbeat is never replayed", () => fake(async () => {
  let tokens = 0;
  const channel = await connectRunnerChannel({
    endpoint, token: () => "token-" + ++tokens,
    reconnect: { baseDelayMs: 1, maxDelayMs: 1, maxAttempts: 1 },
    keepalive: { message: { keepalive: "heartbeat" }, intervalMs: 5 },
  });
  try {
    const events = channel.events();
    const heartbeat = new Promise<string>(resolve => { Socket.waitForSend = resolve; });
    assert.equal(await heartbeat, '{"keepalive":"heartbeat"}');
    channel.send({ keepalive: "before-loss" });
    Socket.sockets[0].close();
    assert.throws(() => channel.send({ keepalive: "while-away" }), /not connected/);
    assert.equal((await events.next()).value?.kind, "disconnected");
    assert.equal((await events.next()).value?.kind, "reconnected");
    assert.equal(tokens, 2);
    assert.deepEqual(Socket.sockets[1].protocols, [protocol, "crucible.bearer.dG9rZW4tMg"]);
    assert.equal(Socket.sockets[1].sent.length, 0);
  } finally {
    channel.close();
  }
}));

test("a channel path that ends a comment stays text and reaches the server as modelled", () => fake(async () => {
  assert.equal("channelPathRan" in globalThis, false);
  const channel = await connectMetricsChannel({ endpoint, reconnect: false });
  channel.close();
  assert.equal(Socket.sockets[0].url.href, "wss://runner.example/metrics*/globalThis.channelPathRan=1;/*");
}));

test("a credential never goes over an unencrypted connection to another machine", () => fake(async () => {
  for (const [address, named] of [
    ["http://runner.example", "ws://runner.example"],
    ["ws://runner.example:8080/prod", "ws://runner.example:8080"],
    ["http://localhost.example.com", "ws://localhost.example.com"],
    ["http://127.0.0.1.example.com", "ws://127.0.0.1.example.com"],
    ["http://notlocalhost", "ws://notlocalhost"],
    ["http://128.0.0.1", "ws://128.0.0.1"],
    ["http://10.127.0.1", "ws://10.127.0.1"],
    ["http://0.0.0.0", "ws://0.0.0.0"],
    ["http://[::2]", "ws://[::2]"],
  ]) {
    for (const config of [{ endpoint: address }, { url: address }, { url: address, allowPlaintextCredentials: false }]) {
      for (const token of ["secret-token", async () => "secret-token"]) {
        await assert.rejects(connectRunnerChannel({ ...config, token }), error => {
          assert.ok(error instanceof ChannelError);
          assert.equal(error.kind, "credentials");
          assert.equal(error.message,
            `refusing to send channel credentials over an unencrypted connection to ${named}: use https or wss, or set allowPlaintextCredentials`);
          return true;
        });
      }
    }
  }
  assert.equal(Socket.sockets.length, 0);
}));

test("a credential reaches this machine unencrypted and any machine encrypted", () => fake(async () => {
  for (const address of [
    "http://localhost:3000", "ws://LOCALHOST", "http://api.localhost", "http://a.b.localhost:3000",
    "http://127.0.0.1:3000", "ws://127.255.255.254", "http://127.1", "http://[::1]:3000", "ws://[0:0:0:0:0:0:0:1]",
    "https://runner.example", "wss://localhost.example.com",
  ]) {
    const channel = await connectRunnerChannel({ endpoint: address, token: "token-1", reconnect: false });
    channel.close();
    assert.deepEqual(Socket.sockets.at(-1)?.protocols, [protocol, "crucible.bearer.dG9rZW4tMQ"], address);
  }
}));

test("an unencrypted channel without a credential still connects", () => fake(async () => {
  for (const token of [undefined, "", () => undefined]) {
    const channel = await connectRunnerChannel({ endpoint: "http://runner.example", token, reconnect: false });
    channel.close();
    assert.deepEqual(Socket.sockets.at(-1)?.protocols, [protocol]);
  }
}));

test("a credential that first appears on a reconnect is refused before a socket opens", () => fake(async () => {
  let calls = 0;
  const channel = await connectRunnerChannel({
    endpoint: "http://runner.example", token: () => ++calls > 1 ? "secret-token" : undefined,
    reconnect: { maxAttempts: 3, baseDelayMs: 1 },
  });
  try {
    const events = channel.events();
    Socket.sockets[0].close();
    assert.equal((await events.next()).value?.kind, "disconnected");
    const closed = (await events.next()).value;
    assert.equal(closed?.kind, "closed");
    assert.equal(closed.error?.kind, "credentials");
    assert.match(closed.error.message, /unencrypted connection to ws:\/\/runner\.example: use https or wss, or set allowPlaintextCredentials$/);
    assert.equal(Socket.sockets.length, 1);
    assert.equal(calls, 2);
  } finally {
    channel.close();
  }
}));

test("allowPlaintextCredentials sends a credential to another machine, on a reconnect too", () => fake(async () => {
  let calls = 0;
  const channel = await connectRunnerChannel({
    endpoint: "http://runner.example", token: () => `token-${++calls}`,
    allowPlaintextCredentials: true, reconnect: { maxAttempts: 3, baseDelayMs: 1 },
  });
  try {
    const events = channel.events();
    Socket.sockets[0].close();
    assert.equal((await events.next()).value?.kind, "disconnected");
    assert.equal((await events.next()).value?.kind, "reconnected");
    assert.deepEqual(Socket.sockets.map(socket => [socket.url.href, socket.protocols]), [
      ["ws://runner.example/runner/socket", [protocol, "crucible.bearer.dG9rZW4tMQ"]],
      ["ws://runner.example/runner/socket", [protocol, "crucible.bearer.dG9rZW4tMg"]],
    ]);
  } finally {
    channel.close();
  }
}));

test("credential cancellation and bounded reconnect stop without leaking a socket", () => fake(async () => {
  await assert.rejects(
    connectRunnerChannel({ endpoint, token: () => new Promise(() => {}), connectTimeoutMs: 5 }),
    /timed out/,
  );
  assert.equal(Socket.sockets.length, 0);
  let calls = 0;
  const channel = await connectRunnerChannel({
    endpoint, token: () => {
      if (++calls > 1) throw new Error("credentials expired");
      return "token";
    },
    reconnect: { maxAttempts: 2, baseDelayMs: 1 },
  });
  try {
    const events = channel.events();
    Socket.sockets[0].close();
    assert.equal((await events.next()).value?.kind, "disconnected");
    const closed = (await events.next()).value;
    assert.equal(closed?.kind, "closed");
    assert.ok(closed?.error instanceof ChannelError);
    assert.equal(closed.error.kind, "credentials");
    assert.equal((await events.next()).done, true);
    assert.equal(calls, 2);
  } finally {
    channel.close();
  }
}));


test("channel big integers enforce the Rust wire digit limit before expanding exponents", () => {
  assert.equal(fromWire(channelBigInteger, parseJson("1e9999")), 10n ** 9999n);
  assert.throws(() => fromWire(channelBigInteger, parseJson("1e10000")), /outside range/);
  assert.throws(() => toWire(channelBigInteger, 10n ** 10000n), /outside range/);
});

test("a handshake that omits the negotiated channel protocol rejects and closes the socket", () => fake(async () => {
  Socket.selectedProtocol = "";
  await assert.rejects(connectRunnerChannel({ endpoint, token: "token" }),
    error => error instanceof ChannelError && error.kind === "handshake");
  assert.equal(Socket.sockets[0].readyState, 3);
}));

test("receive queue overflow closes the socket and reports backpressure", () => fake(async () => {
  const channel = await connectRunnerChannel({ endpoint, token: "token", reconnect: false });
  try {
    const socket = Socket.sockets[0];
    for (let item = 0; item < 64; item++) socket.receive('{"offer":"job"}');
    assert.equal(channel.connected, true);
    socket.receive('{"offer":"overflow"}');
    assert.equal(channel.connected, false);
    const events = channel.events();
    for (let item = 0; item < 64; item++) {
      assert.deepEqual((await events.next()).value, { kind: "message", message: { offer: "job" } });
    }
    const closed = (await events.next()).value;
    assert.equal(closed?.kind, "closed");
    assert.equal(closed?.error?.kind, "backpressure");
    assert.equal((await events.next()).done, true);
  } finally {
    channel.close();
  }
}));

test("send buffer overflow refuses the new message without closing the socket", () => fake(async () => {
  const channel = await connectRunnerChannel({ endpoint, token: "token", reconnect: false });
  try {
    const socket = Socket.sockets[0];
    const message = { keepalive: "ping" };
    socket.bufferedAmount = 64 * 128 * 1024 - JSON.stringify(message).length;
    channel.send(message);
    socket.bufferedAmount++;
    assert.throws(() => channel.send(message), /send buffer is full/);
    assert.deepEqual(socket.sent, [JSON.stringify(message)]);
    assert.equal(channel.connected, true);
  } finally {
    channel.close();
  }
}));

test("generated channels enforce range, pattern, collection and unit constraints in both directions", () => fake(async () => {
  const channel = await connectMetricsChannel({ endpoint, token: "token", reconnect: false });
  try {
    const events = channel.events();
    const socket = Socket.sockets[0];
    const metrics: Metrics = {
      count: 1, amount: new Decimal("-1e-2"), sample: Math.fround(0.7), ratio: 0.7,
      label: "runner", items: [1, 2], counts: { success: 2 },
    };
    const valid = { metrics };
    const wire = stringifyJson(valid);
    channel.send(valid);
    assert.equal(socket.sent[0], wire);
    socket.receive(wire);
    const received = (await events.next()).value;
    assert.equal(received?.kind, "message");
    assert.ok(received.message.metrics?.amount.equals(metrics.amount));

    for (const invalid of [
      { count: 0 }, { count: -5 }, { count: 11 },
      { amount: new Decimal("-0.016") }, { amount: new Decimal("2.25000000000000000001") },
      { sample: 0.7000001 }, { ratio: 0.71 }, { label: "Runner1" },
      { items: [1, 1] }, { counts: { BadKey: 2 } },
    ] satisfies Partial<Metrics>[]) {
      const message = { metrics: { ...metrics, ...invalid } };
      assert.throws(() => channel.send(message), /client model/);
      socket.receive(stringifyJson(message));
      assert.equal((await events.next()).value?.kind, "invalid");
    }

    channel.send({ done: {} });
    assert.equal(socket.sent[1], '{"done":{}}');
    socket.receive('{"done":{}}');
    assert.deepEqual((await events.next()).value, { kind: "message", message: { done: {} } });
    // @ts-expect-error Send also checks values from untyped callers.
    assert.throws(() => channel.send({ done: { unexpected: true } }), /client model/);
    socket.receive('{"done":{"unexpected":true}}');
    assert.equal((await events.next()).value?.kind, "invalid");
  } finally {
    channel.close();
  }
}));
