import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { setTimeout as delay } from "node:timers/promises";
import { runInNewContext } from "node:vm";
import test from "node:test";

import { createWindow } from "../../../crucible-codegen-docs/tests/site/fake-dom.mjs";

const base = process.env.CRUCIBLE_STREAMING_URL || "http://localhost";
const contentType = "text/event-stream; charset=utf-8; crucible-stream=1";
const route = (operation) => `#/op/example.streams%23${operation}`;
const runtime = (name) => readFileSync(new URL(name, import.meta.url), "utf8");
const renderer = "../../../crucible-explorer-assets/runtime/explorer.js";
const tryIt = "../../src/explorer/runtime/try-it.js";
const description = "../../../crucible-codegen-docs/tests/golden/server-stream/describe.json";
const state = (app) => app.querySelector(".cx-try-stream-state").textContent;
const items = (app) => app.querySelectorAll(".cx-try-stream-items li").map((item) => item.textContent);
const button = (app, title) => app.querySelectorAll("button").find((node) => node.textContent === title);
const send = (app) => app.querySelector("form").listeners.submit[0]({ preventDefault() {} });

async function start(operation, fetch, loadAssets) {
  const { win, doc, app } = createWindow({ hash: route(operation) });
  const createElement = doc.createElement;
  doc.createElement = (tag) => Object.assign(createElement(tag), { ownerDocument: doc });
  doc.readyState = "loading";
  Object.assign(win, {
    location: { href: `${base}/explorer/`, hash: route(operation) },
    sessionStorage: { getItem: () => null, setItem() {} },
    AbortController, Headers, URL, TextDecoder, TextEncoder, Uint8Array, structuredClone,
    fetch,
  });
  await loadAssets(win);
  await win.CrucibleExplorer.boot(win);
  return { win, app };
}

function local(operation, fetch, configure) {
  return start(operation, fetch, (win) => {
    win.CRUCIBLE_DESCRIPTION = JSON.parse(runtime(description));
    configure?.(win.CRUCIBLE_DESCRIPTION);
    win.CRUCIBLE_EXPLORER_CONFIG = {};
    runInNewContext(runtime(renderer), win);
    runInNewContext(runtime(tryIt), win);
  });
}

test("the native-client fallback offers unbuffered curl for streams", async () => {
  const { app } = await local("Watch", () => assert.fail("the fallback sent a request"), (model) => {
    model.operations["example.streams#Watch"].callable = false;
  });
  assert.match(app.querySelector(".cx-panel pre").textContent, /curl -i --no-buffer -X GET/);
  assert.equal(app.querySelector("form"), null);
});

async function until(check, message) {
  const deadline = Date.now() + 3000;
  while (!check()) {
    assert.ok(Date.now() < deadline, message);
    await delay(5);
  }
}

function streamingBody(options = { headers: { "content-type": contentType } }) {
  let controller;
  let cancelled = 0;
  const body = new ReadableStream({
    start(value) { controller = value; },
    cancel() { cancelled++; },
  });
  return {
    response: new Response(body, options),
    write(data) { controller.enqueue(typeof data === "string" ? new TextEncoder().encode(data) : data); },
    close() { controller.close(); },
    fail(error) { controller.error(error); },
    get cancelled() { return cancelled; },
  };
}

test("items render before EOF across split UTF-8, CRLF and multiline SSE data", async () => {
  const stream = streamingBody();
  let signal;
  const { win, app } = await local("Watch", async (url, options) => {
    assert.equal(new URL(url).pathname, "/events");
    assert.equal(options.headers.get("Accept"), "text/event-stream; crucible-stream=1");
    signal = options.signal;
    return stream.response;
  });
  const done = send(app);
  assert.equal(button(app, "Send request").disabled, true);
  assert.equal(button(app, "Cancel stream").disabled, false);
  await button(app, "Copy as curl").listeners.click[0]();
  assert.match(win.navigator.clipboard.copied[0], /curl -i --no-buffer -X GET/);
  stream.write("\uFEFF: heartbeat\r\nid: 42\r\nretry: 1\r\ndata: {\r\ndata: \"ready\": \"");
  const rest = new TextEncoder().encode('☀", "large": 9007199254740993}\r\r');
  stream.write(rest.slice(0, 1));
  stream.write(rest.slice(1));
  await until(() => items(app).length === 1, "first item did not render before EOF");
  assert.deepEqual(items(app), ['{\n"ready": "☀", "large": 9007199254740993}']);
  assert.equal(state(app), "Streaming…");
  win.setHash(`${route("Watch")}/response`);
  win.setHash("#cx-response");
  win.setHash(`${route("Watch")}/response`);
  assert.equal(signal.aborted, false);
  assert.equal(items(app).length, 1);
  stream.write("\nevent: crucible.complete\r\ndata: {}\r\n\r");
  await delay(5);
  assert.equal(state(app), "Streaming…");
  stream.write("\n");
  stream.close();
  await done;
  assert.equal(state(app), "Stream completed.");
  assert.equal(button(app, "Cancel stream").disabled, true);
  assert.equal(button(app, "Send request").disabled, false);
  assert.equal(stream.response.body.locked, false);
});

test("a connection failure keeps displayed items and releases the reader", async () => {
  const stream = streamingBody();
  const { app } = await local("Watch", async () => stream.response);
  const done = send(app);
  stream.write('data: {"ready":"first"}\n\n');
  await until(() => items(app).length === 1, "the first item did not arrive");
  stream.fail(new Error("connection reset"));
  await done;
  assert.deepEqual(items(app), ['{"ready":"first"}']);
  assert.equal(state(app), "Stream interrupted: connection reset");
  assert.equal(stream.response.body.locked, false);
});

test("an oversized opening error shows its HTTP status and stops reading at the preview limit", async () => {
  const stream = streamingBody({ status: 400, headers: { "x-crucible-error": "GatewayFailure" } });
  const { app } = await local("Watch", async () => stream.response);
  const done = send(app);
  const preview = app.querySelector(".cx-try-response");
  await until(() => preview.textContent.includes("HTTP 400"), "opening headers were not displayed");
  stream.write(`${"x".repeat(1024 * 1024)}outside-the-limit`);
  await done;
  assert.equal(state(app), "Stream opening failed (HTTP 400).");
  assert.match(preview.textContent, /Error code: GatewayFailure/);
  assert.match(preview.textContent, /Response preview limited to 1 MiB/);
  assert.doesNotMatch(preview.textContent, /Modeled error|outside-the-limit/);
  assert.equal(stream.cancelled, 1);
  assert.equal(stream.response.body.locked, false);
});

test("an opening response held at the exact preview cap releases its reader", async () => {
  const stream = streamingBody({ status: 503 });
  const { app } = await local("Watch", async () => stream.response);
  const done = send(app);
  stream.write("x".repeat(1024 * 1024));
  await until(() => stream.cancelled === 1, "the reader waited for EOF at the preview cap");
  await done;
  assert.match(app.querySelector(".cx-try-response").textContent, /Response preview limited to 1 MiB/);
  assert.equal(stream.response.body.locked, false);
});

test("an unknown stream profile falls back to curl without a form", async () => {
  const { app } = await local("Watch", () => assert.fail("the fallback sent a request"), (model) => {
    model.operations["example.streams#Watch"].stream.profile = "crucible-json-sse/2";
  });
  assert.match(app.querySelector(".cx-panel pre").textContent, /curl -i --no-buffer -X GET/);
  assert.equal(app.querySelector("form"), null);
});

test("an opening error without an error header is not named from its status alone", async () => {
  const stream = streamingBody({ status: 503 });
  const { app } = await local("Watch", async () => stream.response);
  const done = send(app);
  stream.write("upstream down");
  stream.close();
  await done;
  const preview = app.querySelector(".cx-try-response").textContent;
  assert.match(preview, /upstream down/);
  assert.doesNotMatch(preview, /Modeled error/);
});

test("an unmodeled late error is labelled as such", async () => {
  const stream = streamingBody();
  const { app } = await local("Watch", async () => stream.response);
  const done = send(app);
  stream.write('event: crucible.error\ndata: {"type":"InternalFailure","status":500,"error":{}}\n\n');
  stream.close();
  await done;
  assert.equal(state(app), "Late stream error: InternalFailure (status 500)");
});

test("an optional LF at the byte limit cannot publish an oversized item", async () => {
  const stream = streamingBody();
  const { app } = await local("Watch", async () => stream.response);
  const done = send(app);
  stream.write('data: {"ready":"first"}\n\n');
  await until(() => items(app).length === 1, "the first item did not arrive");
  const data = "x".repeat(1024 * 1024 - 'data: {"ready":""}\r\r'.length);
  stream.write(`data: {"ready":"${data}"}\r\r`);
  stream.write("\n");
  await done;
  assert.match(state(app), /event exceeds 1 MiB/);
  assert.deepEqual(items(app), ['{"ready":"first"}']);
  assert.equal(stream.response.body.locked, false);
});

test("cancelling during opening or reading releases the request without replay", async () => {
  const stream = streamingBody();
  const signals = [];
  const { app } = await local("Watch", async (_url, { signal }) => {
    signals.push(signal);
    if (signals.length > 1) return stream.response;
    return new Promise((_, reject) => signal.addEventListener("abort", () => reject(signal.reason), { once: true }));
  });
  let done = send(app);
  assert.equal(state(app), "Opening stream…");
  await send(app);
  button(app, "Cancel stream").click();
  await done;
  assert.equal(state(app), "Stream cancelled.");
  assert.equal(signals.length, 1);
  assert.equal(signals[0].aborted, true);
  done = send(app);
  stream.write('data: {"ready":"first"}\n\n');
  await until(() => items(app).length === 1, "first item was not displayed");
  button(app, "Cancel stream").click();
  await done;
  assert.equal(state(app), "Stream cancelled.");
  assert.equal(items(app).length, 1);
  assert.equal(signals.length, 2);
  assert.equal(signals[1].aborted, true);
  assert.equal(stream.cancelled, 1);
  assert.equal(stream.response.body.locked, false);
});

test("leaving the operation cancels its response before mounting a new panel", async () => {
  const stream = streamingBody();
  let signal;
  const { win, app } = await local("Watch", async (_url, options) => {
    signal = options.signal;
    return stream.response;
  });
  const done = send(app);
  await until(() => state(app) === "Streaming…", "the response did not open");
  win.setHash(route("Read"));
  await done;
  assert.equal(signal.aborted, true);
  assert.equal(stream.cancelled, 1);
  assert.ok(button(app, "Next page"));
  assert.equal(button(app, "Cancel stream"), undefined);
});

test("a late terminal waits for EOF and the viewer bounds retained items", async () => {
  const stream = streamingBody();
  const { app } = await local("Watch", async () => stream.response);
  const done = send(app);
  stream.write(Array.from({ length: 101 }, (_, index) => `data: {"ready":"${index}"}\n\n`).join(""));
  stream.write('event: crucible.error\ndata: {"type":"WorkFailed","status":503,"error":{"message":"<b>failed</b>"}}\n\n');
  await until(() => items(app).length === 100, "the stream did not fill the viewer");
  assert.match(app.textContent, /101 items received \(showing the latest 100\)/);
  assert.equal(items(app)[0], '{"ready":"1"}');
  assert.equal(state(app), "Streaming…");
  stream.close();
  await done;
  assert.equal(state(app), "Modeled late stream error: WorkFailed (status 503)");
  assert.match(app.querySelectorAll(".cx-try-response")[1].textContent, /<b>failed<\/b>/);
  assert.equal(app.querySelectorAll("b").length, 0);
});

test("the viewer evicts items when their combined frame bytes exceed its budget", async () => {
  const stream = streamingBody();
  const { app } = await local("Watch", async () => stream.response);
  const done = send(app);
  const first = `{"ready":"${"a".repeat(600 * 1024)}"}`;
  const second = `{"ready":"${"b".repeat(600 * 1024)}"}`;
  stream.write(`data: ${first}\n\ndata: ${second}\n\nevent: crucible.complete\ndata: {}\n\n`);
  stream.close();
  await done;
  assert.equal(state(app), "Stream completed.");
  assert.deepEqual(items(app), [second]);
  assert.match(app.textContent, /2 items received \(showing the latest 1\)/);
});

test("malformed or interrupted streams fail explicitly and release the reader", async (t) => {
  const complete = "event: crucible.complete\ndata: {}\n\n";
  const fullSizeFrame = `data: {"ready":"${"x".repeat(1024 * 1024 - 'data: {"ready":""}\r\n\r\n'.length)}"}\r\n\r\n`;
  const fullSizeBareCR = `data: {"ready":"${"x".repeat(1024 * 1024 - 'data: {"ready":""}\r\r'.length)}"}\r\r`;
  for (const [name, body, expected, type] of [
    ["zero-item success", complete, /Stream completed/],
    ["inclusive frame size", fullSizeFrame + complete, /Stream completed/],
    ["inclusive bare CR frame size", fullSizeBareCR + complete, /Stream completed/],
    ["no terminal", 'data: {"ready":"first"}\n\n', /Stream truncated/],
    ["partial terminal", complete.slice(0, -1), /Stream truncated/],
    ["duplicate terminal", complete.repeat(2), /data after terminal event/],
    ["after late error", 'event: crucible.error\ndata: {"type":"WorkFailed","status":503,"error":{}}\n\n: heartbeat\n', /data after terminal event/],
    ["unknown event", "event: crucible.unknown\ndata: {}\n\n", /unsupported event/],
    ["erroneous late status", 'event: crucible.error\ndata: {"type":"WorkFailed","status":200,"error":{}}\n\n', /invalid terminal error envelope/],
    ["invalid JSON", "data: not-json\n\n", /invalid JSON/],
    ["invalid item", "data: []\n\n", /expected a JSON object/],
    ["invalid completion", "event: crucible.complete\ndata: []\n\n", /invalid completion/],
    ["UTF-8", Uint8Array.of(0xff, 10), /invalid UTF-8/],
    ["frame size", `:${"x".repeat(1024 * 1024)}\n`, /event exceeds 1 MiB/],
    ["CRLF frame size", `:${"x".repeat(1024 * 1024 - 3)}\r\r\n`, /event exceeds 1 MiB/],
    ["unsupported profile", complete, /expected text\/event-stream with Crucible profile 1/, "text/event-stream; crucible-stream=2"],
  ]) {
    await t.test(name, async () => {
      const response = new Response(body, { headers: { "content-type": type || contentType } });
      const { app } = await local("Watch", async () => response);
      await send(app);
      assert.match(state(app), expected);
      assert.equal(response.body.locked, false);
    });
  }
});

test("served explorer consumes streams through normal Rust HTTP routes", { skip: !process.env.CRUCIBLE_STREAMING_URL, timeout: 15000 }, async () => {
  const calls = [];
  const fetchOperation = (url, options) => {
    calls.push({ url, options });
    return fetch(url, options);
  };
  const { win, app } = await start("Publish", fetchOperation, async (win) => {
    const index = await fetch(`${base}/explorer/`);
    assert.equal(index.status, 200);
    for (const [, name] of (await index.text()).matchAll(/<script src="([^"]+)" defer><\/script>/g)) {
      const asset = await fetch(`${base}/explorer/${name}`);
      assert.equal(asset.status, 200, name);
      runInNewContext(await asset.text(), win, { filename: name });
    }
    assert.equal(win.CRUCIBLE_DESCRIPTION.operations["example.streams#Publish"].callable, true);
  });
  const topic = (value) => { app.querySelector(".cx-try-json").value = JSON.stringify({ topic: value }); };
  topic("hold");
  const held = send(app);
  try {
    await until(() => items(app).length === 1, "held Rust stream did not show its first item");
    assert.deepEqual(items(app), ['{"ready":"first"}']);
    assert.equal(state(app), "Streaming…");
    assert.equal(calls[0].options.method, "POST");
  } finally {
    button(app, "Cancel stream").click();
    await held;
  }
  assert.equal(state(app), "Stream cancelled.");
  assert.equal(calls[0].options.signal.aborted, true);

  topic("typed");
  await send(app);
  assert.match(state(app), /Modeled late stream error: WorkFailed \(status 503\)/);
  assert.match(app.querySelector(".cx-try-response").textContent, /^HTTP 200/);
  assert.match(app.querySelectorAll(".cx-try-response")[1].textContent, /step failed/);
  assert.equal(items(app).length, 1);

  topic("open-fail");
  await send(app);
  assert.match(state(app), /Stream opening failed \(HTTP 503\)/);
  assert.match(app.querySelector(".cx-try-response").textContent, /Modeled error: WorkFailed/);
  assert.equal(items(app).length, 0);

  win.setHash(route("Watch"));
  await send(app);
  assert.equal(calls[3].options.method, "GET");
  assert.equal(state(app), "Stream completed.");
  assert.deepEqual(items(app), ['{"ready":"first"}']);

  win.setHash(route("Read"));
  await send(app);
  assert.equal(calls[4].options.signal, undefined);
  assert.equal(calls[4].options.headers.get("accept"), null);
  assert.match(app.querySelector(".cx-try-response").textContent, /"value": "unary"/);
  assert.equal(button(app, "Cancel stream"), undefined);
  assert.equal(calls.length, 5);
});
