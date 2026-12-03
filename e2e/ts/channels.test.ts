import { test } from "node:test";
import assert from "node:assert/strict";
import { ChannelError, connectRunnerChannel } from "../generated/runner-ts/src/index.js";

const endpoint = process.env.RUNNER_URL!;
const token = "runner-token";
const wsUrl = endpoint.replace(/^http/, "ws") + "/runner/socket";
const get = async (path: string): Promise<string[]> => (await fetch(endpoint + path)).json() as Promise<string[]>;

async function eventually(check: () => Promise<boolean>) {
  for (let i = 0; i < 100; i++) {
    if (await check()) return;
    await new Promise(resolve => setTimeout(resolve, 20));
  }
  throw new Error("runner state did not change");
}

test("authentication and permissions refuse the handshake before the socket opens", async () => {
  for (const refused of [undefined, "bad-token", "stranger-token", "banned-token"]) {
    await assert.rejects(connectRunnerChannel({ endpoint, token: refused }), /handshake/);
  }
  assert.deepEqual(await get("/test/connections"), []);
  assert.deepEqual(await get("/test/log"), ["refused runner-banned"]);
});

test("typed messages, unsolicited push, close and Gone over the HTTP host", async () => {
  const channel = await connectRunnerChannel({ url: wsUrl, token });
  try {
    const messages = channel[Symbol.asyncIterator]();
    channel.send({ hello: { name: "runner-7" } });
    assert.deepEqual((await messages.next()).value, { notice: { text: "hello runner-7" } });
    channel.send({ keepalive: "ping" });
    assert.deepEqual((await messages.next()).value, { offer: "ping" });
    const [id] = await get("/test/connections");
    const push = () => fetch(endpoint + "/test/push/" + id, { method: "POST" });
    assert.equal((await push()).status, 204);
    assert.deepEqual((await messages.next()).value, { offer: "outside" });
    channel.close();
    assert.equal((await messages.next()).done, true);
    await eventually(async () => (await get("/test/connections")).length === 0);
    assert.equal((await push()).status, 410);
  } finally {
    channel.close();
  }
});

test("misshaped and oversized messages are rejected by both the client and the host", async () => {
  const channel = await connectRunnerChannel({ endpoint, token, reconnect: false });
  try {
    for (const [message, kind] of [
      [{ hello: { name: "" } }, "invalid"],
      [{ keepalive: "é".repeat(65_536) }, "tooLarge"],
    ] as const) {
      try {
        channel.send(message);
        throw new Error("send accepted");
      } catch (error) {
        assert.ok(error instanceof ChannelError);
        assert.equal(error.kind, kind);
      }
    }
  } finally {
    channel.close();
  }
  for (const [message, code] of [
    ["not json", 1007],
    ['{"hello":{"name":""}}', 1007],
    [JSON.stringify({ keepalive: "x".repeat(131_072) }), 1009],
  ] as const) {
    const socket = new WebSocket(wsUrl, ["crucible.json.v1", "crucible.bearer." + btoa(token)]);
    const closed = new Promise<number>((resolve, reject) => {
      socket.addEventListener("open", () => socket.send(message), { once: true });
      socket.addEventListener("error", () => reject(new Error("raw WebSocket failed")), { once: true });
      socket.addEventListener("close", event => resolve(event.code), { once: true });
    });
    assert.equal(await closed, code);
  }
  await eventually(async () => (await get("/test/connections")).length === 0);
});
