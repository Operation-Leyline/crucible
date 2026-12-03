// Renderer tests: `node --test crates/crucible-codegen-docs/tests/site`.
// No npm packages. The goldens are the generator's own describe.json output, so
// a contract change that the renderer cannot handle fails here.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync, readdirSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { createWindow } from "./fake-dom.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const crate = join(here, "..", "..");
const assets = join(crate, "..", "crucible-explorer-assets", "runtime");
const x = createRequire(import.meta.url)(join(assets, "explorer.js"));
const golden = (name) => JSON.parse(readFileSync(join(crate, "tests", "golden", name, "describe.json"), "utf8"));

const WEATHER = golden("weather-internal");
const WEATHER_EXTERNAL = golden("weather-external");
const CATALOG = golden("catalog-internal");
const STREAMS = golden("server-stream");
const PERMISSIONS = golden("permissions-internal");
const PERMISSIONS_EXTERNAL = golden("permissions-external");
const MIXED_FILTERS = golden("mixed-internal-filters");
const SAMPLES = golden("samples-external");
const LINKS = golden("links-internal");
const LINKS_EXTERNAL = golden("links-external");
const HISTORY = golden("history-internal");
const HISTORY_EXTERNAL = golden("history-external");
const VERSIONED = golden("versioned-external");
const VERSION_HEADER_REQUIRED = golden("version-header-required");
const VERSIONED_V1 = golden("versioned-v1-external");
const VERSIONED_V2 = golden("versioned-v2-external");
const SENDER = golden("sender-external");
const ROLES = golden("roles-leyline-internal");
const ROLES_EXTERNAL = golden("roles-leyline-external");
const GRANTED = golden("roles-granted-by-internal");
const GRANTED_EXTERNAL = golden("roles-granted-by-external");
// Weather's internal description with its schemas shared and omitted.
const schemas = (name) => JSON.parse(readFileSync(join(crate, "tests", "golden", "schemas", `${name}.json`), "utf8"));
const WEATHER_SHARED = schemas("weather-shared");
const WEATHER_OMIT = schemas("weather-omit");
const DESCRIPTIONS = { MIXED_FILTERS, VERSION_HEADER_REQUIRED, WEATHER, WEATHER_EXTERNAL, CATALOG, STREAMS, PERMISSIONS, PERMISSIONS_EXTERNAL, SAMPLES, LINKS, LINKS_EXTERNAL, HISTORY, HISTORY_EXTERNAL, VERSIONED, VERSIONED_V1, VERSIONED_V2, WEATHER_SHARED, WEATHER_OMIT, SENDER, ROLES, ROLES_EXTERNAL, GRANTED, GRANTED_EXTERNAL };

// ---- walking rendered nodes ----------------------------------------------

function walk(node, visit) {
  visit(node);
  if (typeof node !== "object") return;
  for (const child of node.children) walk(child, visit);
}
const nodes = (view) => {
  const out = [];
  for (const root of [view].flat(Infinity).filter(Boolean)) walk(root, (n) => out.push(n));
  return out;
};
const textOf = (view) =>
  nodes(view)
    .filter((n) => typeof n === "string" || typeof n === "number")
    .join("\n");
const elements = (view, tag) => nodes(view).filter((n) => typeof n === "object" && (!tag || n.tag === tag));
const htmlOf = (view) => [view].flat(Infinity).filter(Boolean).map(x.toHTML).join("");

test("the service reference lists channels and links their message types", () => {
  const description = structuredClone(STREAMS);
  const message = "example.streams#Progress";
  description.channels = {
    "example.streams#Updates": {
      name: "Updates", path: "/updates/socket", clientMessage: message, serverMessage: message,
    },
  };
  const html = htmlOf(x.pageFor(x.index(description), { kind: "overview" }).view);
  assert.match(html, /WebSocket channels/);
  assert.match(html, /<code>\/updates\/socket<\/code>/);
  assert.match(html, /Client message<\/dt><dd><a href="#\/shape\/example.streams%23Progress">Progress/);
  assert.match(html, /Server message<\/dt><dd><a href="#\/shape\/example.streams%23Progress">Progress/);
});

test("stream references link the item and late error shapes and show SSE examples", () => {
  const model = x.index(STREAMS);
  const watch = x.operationView(model, "example.streams#Watch");
  const html = htmlOf(watch);
  assert.match(html, /cardinality is <strong>stream<\/strong>/);
  assert.match(html, /href="#\/shape\/example.streams%23Progress">Progress<\/a>/);
  assert.match(html, /Opening errors/);
  assert.match(html, /Late stream errors/);
  assert.match(html, /href="#\/shape\/example.streams%23WorkFailed">WorkFailed<\/a>/);
  assert.match(html, /deadline continues after opening/);
  assert.match(html, /EOF without a terminal event/);
  assert.match(html, /Stream item schema/);
  assert.doesNotMatch(html, /Response parameters|Response body/);
  const copies = (view) => elements(view, "button").map((b) => b.attrs["data-copy"]);
  assert.ok(copies(watch).some((copy) => copy?.endsWith('event: message\ndata: {"ready":"ready"}\n\nevent: crucible.complete\ndata: {}\n\n')));
  const publish = x.operationView(model, "example.streams#Publish");
  assert.ok(copies(publish).some((copy) => copy?.includes('event: message\ndata: {"update":')));
  const unary = htmlOf(x.operationView(model, "example.streams#Read"));
  assert.match(unary, /Response body/);
  assert.doesNotMatch(unary, /text\/event-stream|Late stream errors|Stream item schema/);
});

test("stream wire examples preserve integer precision and fall back for request-only examples", () => {
  const description = structuredClone(STREAMS);
  const id = "example.streams#Watch";
  const watch = description.operations[id];
  watch.sample.output.item = JSON.parse('{"update":{"count":9007199254740993}}');
  watch.sample.output.itemJson = '{"update":{"count":9007199254740993}}';
  watch.sample.fallbacks = [{ path: "input.discarded" }, { path: "output.update" }];
  watch.examples = [{ title: "Request only", input: watch.sample.input }];
  const view = x.operationView(x.index(description), id);
  assert.match(textOf(view), /Request only/);
  assert.match(textOf(view), /Generated response stream/);
  assert.match(textOf(view), /Placeholders that do not meet their constraints: output.update/);
  assert.doesNotMatch(textOf(view), /input.discarded/);
  const wire = elements(view, "button").map((b) => b.attrs["data-copy"]).find((copy) => copy?.includes("event: message"));
  assert.match(wire, /9007199254740993/);
});

// ---- every page renders ---------------------------------------------------

for (const [name, description] of Object.entries(DESCRIPTIONS)) {
  test(`${name}: overview, every operation, shape and resource render`, () => {
    const m = x.index(description);
    const overview = x.overviewView(m);
    assert.match(textOf(overview), new RegExp(description.service.title));
    for (const id of Object.keys(description.operations)) {
      const op = description.operations[id];
      const view = x.operationView(m, id, null);
      const text = textOf(view);
      assert.ok(text.includes(op.name), `${id} title`);
      // Request in protocol form, as the Markdown reference prints it.
      assert.ok(text.includes(x.requestSyntax(op).split("\n")[0]), `${id} request line`);
      assert.ok(text.includes(`HTTP/1.1 ${op.status}`), `${id} response line`);
      // One copy button per example message plus the syntax and schema blocks.
      const copies = elements(view, "button").filter((b) => b.attrs["data-copy"] != null);
      // Without examples, the generated sample's request and response.
      const messages = op.examples.length
        ? op.examples.reduce((n, e) => n + ["input", "output", "error"].filter((k) => e[k] != null).length, 0)
        : 2;
      const bodyShapes = [op.request, op.response].filter((b) => !b.payload && b.body.length).length;
      // A schema block for each schema the description carries.
      const schemaBlocks = ["inputSchema", "outputSchema"].filter((k) => op[k]).length;
      assert.equal(copies.length, 2 + bodyShapes + messages + schemaBlocks, `${id} copy buttons`);
      if (op.pagination) assert.ok(text.includes(op.pagination.inputToken), `${id} pagination`);
      if (op.idempotencyToken) assert.ok(text.includes(op.idempotencyToken), `${id} idempotency token`);
      for (const error of op.errors) assert.ok(text.includes(description.shapes[error].name), `${id} error ${error}`);
    }
    for (const id of Object.keys(description.shapes)) {
      if (id.startsWith("crucible.api#")) continue;
      const view = x.shapeView(m, id);
      assert.ok(textOf(view).includes(description.shapes[id].name), id);
      for (const value of description.shapes[id].values || []) assert.ok(textOf(view).includes(value.name), `${id} ${value.name}`);
      for (const member of description.shapes[id].members) assert.ok(textOf(view).includes(member.name), `${id}.${member.name}`);
    }
    for (const id of Object.keys(description.resources)) {
      assert.ok(textOf(x.resourceView(m, id)).includes(description.resources[id].name));
    }
  });
}

// The definitions an inline schema's root references, directly or through
// another: what a shared schema rebuilds to. An inline schema also lists the
// definitions a member's own constraints replaced, which nothing references.
function referenced(schema, rootName) {
  const defs = schema.$defs;
  const reached = new Set();
  const pending = [rootName];
  const visit = (value) => {
    if (Array.isArray(value)) value.forEach(visit);
    else if (value && typeof value === "object") for (const [k, v] of Object.entries(value)) k === "$ref" ? pending.push(v.slice("#/$defs/".length)) : visit(v);
  };
  while (pending.length) {
    const name = pending.pop();
    if (reached.has(name)) continue;
    reached.add(name);
    visit(defs[name]);
  }
  return { ...schema, $defs: Object.fromEntries([...reached].sort().map((name) => [name, defs[name]])) };
}

test("a shared schema rebuilds to the inline one, and an omitted one has no section", () => {
  const shared = x.index(WEATHER_SHARED);
  assert.ok(WEATHER_SHARED.schemas && WEATHER_SHARED.schemas.mode === "shared" && WEATHER_SHARED.schemas.$defs, "a root schemas map");
  assert.deepEqual(WEATHER_OMIT.schemas, { mode: "omit" });
  assert.equal(WEATHER.schemas, undefined, "inline is the absent mode");
  for (const [id, op] of Object.entries(WEATHER.operations)) {
    for (const key of ["inputSchema", "outputSchema"]) {
      const sharedOp = WEATHER_SHARED.operations[id];
      // Inline descriptions are returned as they are.
      assert.deepEqual(x.operationSchema(WEATHER, op, key), op[key], `${id} ${key} inline`);
      const ref = sharedOp[key].$ref;
      const expected = ref ? referenced(op[key], ref.slice("#/$defs/".length)) : op[key];
      assert.deepEqual(x.operationSchema(shared, sharedOp, key), expected, `${id} ${key} shared`);
      assert.deepEqual(x.operationSchema(WEATHER_SHARED, sharedOp, key), expected, `${id} ${key} from the description`);
      assert.equal(x.operationSchema(WEATHER_OMIT, WEATHER_OMIT.operations[id], key), null, `${id} ${key} omitted`);
    }
    const omitted = x.operationView(x.index(WEATHER_OMIT), id, null);
    assert.ok(!textOf(omitted).includes("JSON Schemas"), `${id}: no schema section`);
    assert.ok(textOf(x.operationView(shared, id, null)).includes("JSON Schemas"), `${id}: shared schemas shown`);
  }
});

test("a sender-signed operation says who calls it and where its signature travels", () => {
  const m = x.index(SENDER);
  const text = textOf(x.operationView(m, "example.hooks#RecordPaymentEvent", null));
  assert.match(text, /Called by Payments Inc\., not by clients of this API/);
  assert.match(text, /Payment-Signature/);
  assert.ok(!textOf(x.operationView(m, "example.hooks#GetAccount", null)).includes("Called by"));
});

test("request syntax places labels, query, headers and the raw payload", () => {
  const op = WEATHER.operations["example.weather#PutCityPhoto"];
  assert.equal(
    x.requestSyntax(op),
    `${op.method} ${op.uri} HTTP/1.1\nContent-Type: image/jpeg\nX-Photo-Caption: {caption}\n\n{photo}`,
  );
  const get = WEATHER.operations["example.weather#GetCity"];
  assert.equal(x.requestSyntax(get), "GET /cities/{cityId}?at={at} HTTP/1.1");
  const write = CATALOG.operations["example.docs#WriteItem"];
  assert.match(x.requestSyntax(write), /^POST \/WriteItem HTTP\/1\.1/);
});

test("operation pages carry parameter and body tables with wire locations", () => {
  const m = x.index(WEATHER);
  const text = textOf(x.operationView(m, "example.weather#GetCity", null));
  assert.match(text, /path: cityId/);
  assert.match(text, /query: at/);
  assert.match(text, /body: city/);
  const photo = textOf(x.operationView(m, "example.weather#PutCityPhoto", null));
  assert.match(photo, /headers: X-Photo-Caption/);
  assert.match(photo, /\bpayload\b/);
});

test("raw blob payload examples show decoded bytes as base64 text", () => {
  const op = WEATHER.operations["example.weather#GetCityPhoto"];
  const example = op.examples.find((e) => e.output && e.output.payload);
  if (example) assert.match(x.exampleMessage(example.output, false, op.status), /<binary payload, base64: /);
});

test("a requirement clause's documentation renders as prose, not Markdown source", () => {
  const m = x.index(PERMISSIONS);
  const [id, op] = Object.entries(PERMISSIONS.operations).find(([, o]) =>
    ((o.requirements || {}).clauses || []).some((c) => c.documentation && c.documentation.includes("`")),
  );
  const clause = op.requirements.clauses.find((c) => c.documentation && c.documentation.includes("`"));
  const cells = elements(x.operationView(m, id, null), "td");
  // The Notes cell holds the build-time HTML, and never the raw backticks.
  assert.ok(cells.some((td) => nodes(td).some((n) => typeof n === "object" && n.html === clause.renderedDocumentation.html)), id);
  assert.ok(!cells.some((td) => nodes(td).includes(clause.documentation)), id);
});

// ---- badges ---------------------------------------------------------------

test("internal, deprecated and unstable badges follow the description", () => {
  const m = x.index(WEATHER);
  const classes = (view) => elements(view, "span").map((s) => s.attrs.class || "");
  const status = x.operationView(m, "example.weather#Status", null);
  assert.ok(classes(status).some((c) => c.includes("cx-internal")), "internal operation");
  assert.match(textOf(status), /Internal API/);
  const sky = x.shapeView(m, "example.weather#Sky");
  assert.ok(classes(sky).some((c) => c.includes("cx-deprecated")), "deprecated enum value");
  assert.match(textOf(sky), /Reported as CLEAR with a cloud cover reading/);
  // External output has no internal badges at all.
  const ext = x.index(WEATHER_EXTERNAL);
  for (const id of Object.keys(WEATHER_EXTERNAL.operations)) {
    assert.ok(!classes(x.operationView(ext, id, null)).some((c) => c.includes("cx-internal")), id);
  }
  // Unstable: flip a note and look for the badge.
  const unstable = structuredClone(WEATHER);
  unstable.operations["example.weather#GetCity"].notes.unstable = true;
  assert.match(textOf(x.operationView(x.index(unstable), "example.weather#GetCity", null)), /Unstable API/);
  assert.ok(classes(x.operationView(x.index(unstable), "example.weather#GetCity", null)).some((c) => c.includes("cx-unstable")));
});

// ---- navigation, search, routes -------------------------------------------

test("navigation groups operations by resource, then service operations, then data types", () => {
  const groups = x.navigation(x.index(WEATHER));
  // One release, the current one: no changelog to list.
  assert.deepEqual(groups.map((g) => g.label), ["City", "Service operations", "Data types"]);
  // The description's order: the lifecycle (create, read, list), then the
  // resource's other operations by name.
  assert.deepEqual(groups[0].entries.map((e) => e.item.name), ["CreateCity", "GetCity", "ListCities", "GetCityPhoto", "PutCityPhoto"]);
  assert.ok(!groups[2].entries.some((e) => e.id.startsWith("crucible.api#")));
});

test("navigation follows the description's resource tree, and an older description is grouped by id", () => {
  const groups = x.navigation(x.index(PERMISSIONS)).filter((g) => g.kind === "resource");
  // Organization is the root; Graph is its child and History is Graph's.
  assert.deepEqual(groups.map((g) => [g.label, g.depth]), [["Organization", 0], ["Graph", 1], ["History", 2]]);
  // A describe.json written before `navigation` existed.
  const older = structuredClone(PERMISSIONS);
  delete older.navigation;
  const before = x.navigation(x.index(older)).filter((g) => g.kind === "resource");
  assert.deepEqual(before.map((g) => [g.label, g.depth]), [["Graph", 0], ["History", 0], ["Organization", 0]]);
  assert.deepEqual(before[0].entries.map((e) => e.item.name), ["ArchiveGraph", "BatchGetGraphs", "CreateGraph", "ExecuteQuery", "GetGraph", "ListGraphs", "RewriteGraph"]);
});

test("search needs every term, keeps matching groups and finds by method or path", () => {
  const groups = x.navigation(x.index(WEATHER));
  const names = (q) => x.filterNavigation(groups, q).flatMap((g) => g.entries.map((e) => e.item.name));
  assert.deepEqual(
    names("photo").sort(),
    ["GetCityPhoto", "GetCityPhotoInput", "GetCityPhotoOutput", "Photo", "PhotoSummary", "PutCityPhoto", "PutCityPhotoInput", "PutCityPhotoOutput"],
  );
  assert.deepEqual(names("get /cities").sort(), ["GetCity", "GetCityPhoto", "ListCities"]);
  assert.deepEqual(names("zzzz-nothing"), []);
  assert.equal(x.filterNavigation(groups, "  ").length, groups.length);
  assert.ok(names("CITY").includes("GetCity"), "case-insensitive");
});

test("hash routes round-trip shape ids that contain # and reject malformed ones", () => {
  for (const id of ["example.weather#GetCity", "a b#c/d%e"]) {
    for (const kind of ["op", "shape", "resource"]) {
      assert.deepEqual(x.parseRoute(x.href(kind, id)), { kind, id, section: null });
    }
  }
  assert.deepEqual(x.parseRoute(x.href("op", "example.weather#GetCity", "errors")), { kind: "op", id: "example.weather#GetCity", section: "errors" });
  assert.deepEqual(x.parseRoute(""), { kind: "overview" });
  assert.deepEqual(x.parseRoute("#/"), { kind: "overview" });
  assert.equal(x.parseRoute("#/op").kind, "missing");
  assert.equal(x.parseRoute("#/op/%E0%A4%A").kind, "missing");
  assert.equal(x.parseRoute("#/bogus/1").kind, "missing");
  const m = x.index(WEATHER);
  assert.match(textOf(x.pageFor(m, { kind: "op", id: "nope#Nope" }).view), /No operation/);
});

test("an unknown description format is refused", () => {
  assert.throws(() => x.index({ format: "crucible.describe/2" }), /unsupported description format/);
});

test("anchors are built from encoded ids, never raw model text", () => {
  const m = x.index(WEATHER);
  for (const el of elements(x.overviewView(m), "a")) {
    assert.match(el.attrs.href, /^(#\/|https?:)/);
  }
});

// ---- model text is never markup -------------------------------------------

test("an operation without examples shows its generated sample, labelled as generated", () => {
  const m = x.index(WEATHER);
  const id = "example.weather#Ping";
  const op = WEATHER.operations[id];
  assert.equal(op.examples.length, 0);
  const view = x.operationView(m, id, null);
  const text = textOf(view);
  assert.match(text, /Generated sample/);
  assert.match(text, /not written by the API's authors/);
  assert.match(text, /the service may still refuse a value/);
  assert.ok(text.includes(x.exampleMessage(op.sample.input, true)), "the sample request");
  const labels = elements(view, "button").map((b) => b.attrs["aria-label"]);
  assert.ok(labels.includes("Copy generated sample request") && labels.includes("Copy generated sample response"));
  // Its heading keeps the examples anchor, so a link to it still lands.
  assert.ok(elements(view, "section").some((s) => s.attrs.id === "cx-examples"));
  // An operation with examples shows them, and no sample.
  const city = textOf(x.operationView(m, "example.weather#GetCity", null));
  assert.match(city, /Examples/);
  assert.doesNotMatch(city, /Generated sample/);
  // A placeholder that misses its constraints is named.
  const fallback = { ...op, sample: { ...op.sample, fallbacks: [{ path: "input.code", shape: "x#Y$code", pattern: "^x$", reason: "r" }] } };
  const described = { ...WEATHER, operations: { ...WEATHER.operations, [id]: fallback } };
  assert.match(textOf(x.operationView(x.index(described), id, null)), /do not meet their constraints: input\.code/);
  // And from the generator: a pattern outside its subset.
  assert.match(textOf(x.operationView(x.index(SAMPLES), "example.samples#Check", null)), /do not meet their constraints: input\.bounded\./);
});

const PAYLOAD = `<img src=x onerror=alert(1)>"'&<script>alert(2)</script>`;
const SAFE_HTML = "<p>&lt;script&gt;alert(3)&lt;/script&gt; <code>&lt;img src=x onerror=alert(4)&gt;</code></p>\n";

// Replace every display string the way a hostile model could, keeping ids and
// references (map keys, `target`, `errors`...) intact so pages still resolve.
function poison(value, key = "") {
  const DISPLAY = new Set([
    "name", "wireName", "targetName", "title", "message", "since", "pattern", "version", "text", "markdown",
    "wireCode", "bodyDiscriminator", "discriminatorHeader", "mediaType", "idempotencyToken", "default", "wireDefault",
    "added", "changed", "missing", "from", "sunset", "current", "member", "members", "into",
  ]);
  if (Array.isArray(value)) return value.map((v) => poison(v, key));
  if (value && typeof value === "object") {
    const out = {};
    for (const [k, v] of Object.entries(value)) {
      if (k === "html") out[k] = v === "" ? "" : SAFE_HTML;
      // A sample's messages, and a fallback naming a hostile path.
      else if (k === "sample") out[k] = { ...everyString(v), fallbacks: [{ path: `${PAYLOAD}path`, shape: "x#Y$z", pattern: PAYLOAD, reason: PAYLOAD }] };
      else if (k === "examples" || k === "headers" || k === "protocolHeaders" || k === "responseProtocolHeaders") out[k] = everyString(v);
      else if (k === "externalDocs") out[k] = { [PAYLOAD]: "javascript:alert(5)", "<b>docs</b>": "https://example.com/?a=<b>" };
      else if (k === "value" && typeof v === "string") out[k] = PAYLOAD;
      else out[k] = poison(v, k);
    }
    return out;
  }
  return typeof value === "string" && DISPLAY.has(key) ? `${PAYLOAD}${key}` : value;
}
// Text that appears in wire examples: bodies, header names and values, titles.
function everyString(value, key = "") {
  if (Array.isArray(value)) return value.map((v) => everyString(v, key));
  if (value && typeof value === "object") return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, everyString(v, k)]));
  if (typeof value !== "string") return value;
  if (key === "html") return value === "" ? "" : SAFE_HTML;
  return ["uri", "method", "shape", "kind", "encoding"].includes(key) ? value : `${PAYLOAD}${key}`;
}

const HOSTILE = poison(WEATHER);
const HOSTILE_HISTORY = poison(HISTORY);
const KNOWN_TAGS = "div|span|a|h1|h2|h3|p|ul|li|nav|main|section|header|table|caption|thead|tbody|tr|th|td|code|pre|button|dl|dt|dd|details|summary|strong";

function allViews(description) {
  const m = x.index(description);
  const views = [x.overviewView(m), ...x.navigation(m).map((g) => x.navView(m, [g], { kind: "overview" }))];
  for (const id of Object.keys(description.operations)) views.push(x.operationView(m, id, null));
  for (const id of Object.keys(description.shapes)) views.push(x.shapeView(m, id));
  for (const id of Object.keys(description.resources)) views.push(x.resourceView(m, id));
  for (const release of m.releases) views.push(x.releaseView(m, release.name));
  return views;
}

test("XSS: model strings render as text, only documentation.html is markup", () => {
  const allowed = new Set([SAFE_HTML]);
  let hostileTexts = 0;
  for (const view of [...allViews(HOSTILE), ...allViews(HOSTILE_HISTORY)]) {
    const all = nodes(view);
    // The only markup entry point is a documentation html node, with exactly
    // the (pre-sanitised) string the description carried.
    for (const n of all) {
      if (typeof n !== "object") continue;
      if (n.html != null) {
        assert.ok(allowed.has(n.html), `unexpected html: ${n.html}`);
        assert.equal(n.attrs.class, "cx-doc");
      }
      for (const [k, v] of Object.entries(n.attrs)) {
        assert.ok(!/^on./i.test(k) && k !== "style", `attribute ${k}`);
        if (k === "href") assert.match(String(v), /^(#\/[^<>"' ]*|https:\/\/)/, `href ${v}`);
        assert.ok(!/^\s*javascript:/i.test(String(v)), `${k}=${v}`);
      }
    }
    if (textOf(view).includes("<img src=x onerror=alert(1)>")) hostileTexts += 1;
    // Serialised without documentation html, no model markup is a tag.
    const serial = [view].flat(Infinity).filter(Boolean).map((n) => x.toHTML(stripHtml(n))).join("");
    assert.ok(!/<img|<script|<b>|<svg|<iframe/i.test(serial), serial.slice(0, 200));
    assert.ok(!new RegExp(`<(?!/?(?:${KNOWN_TAGS})[\\s>/])`).test(serial), "a tag outside the renderer's own set");
  }
  assert.ok(hostileTexts > 20, `hostile text should be shown, as text, on many pages (${hostileTexts})`);
  // A fallback's path is model text too: shown, never markup.
  const ping = x.operationView(x.index(HOSTILE), "example.weather#Ping", null);
  assert.ok(textOf(ping).includes(`${PAYLOAD}path`), "the hostile fallback path, as text");
});

function stripHtml(node) {
  if (typeof node !== "object") return node;
  return { ...node, html: null, children: node.children.map(stripHtml) };
}

test("XSS: javascript: links and unknown schemes never become anchors", () => {
  const m = x.index(HOSTILE);
  const all = [x.overviewView(m), ...Object.keys(HOSTILE.operations).map((id) => x.operationView(m, id, null))];
  const anchors = all.flatMap((v) => elements(v, "a")).map((a) => a.attrs.href);
  assert.ok(anchors.every((h) => !/^javascript:/i.test(h)));
  // The unsafe link text survives as text so nothing is silently dropped.
  assert.ok(all.some((v) => textOf(v).includes("javascript:alert(5)")));
  // A safe https link is still a link.
  const svc = structuredClone(WEATHER);
  assert.ok(elements(x.overviewView(x.index(svc)), "a").some((a) => a.attrs.href === "https://weather.example/docs"));
});

test("XSS: the DOM boot path writes innerHTML only for documentation, and only its own html", () => {
  const { win, doc, app } = createWindow({ description: HOSTILE });
  x.start(app, HOSTILE, { window: win });
  for (const route of ["#/", "#/op/example.weather%23CreateCity", "#/shape/example.weather%23Sky", "#/resource/example.weather%23City"]) {
    win.setHash(route);
  }
  assert.ok(doc.htmlWrites.length > 0);
  for (const write of doc.htmlWrites) {
    assert.equal(write.element.className, "cx-doc");
    assert.equal(write.html, SAFE_HTML);
  }
  // Text nodes carry the hostile strings verbatim.
  assert.ok(app.textContent.includes("<img src=x onerror=alert(1)>"));
});

test("source hygiene: one innerHTML write, no eval-like calls, no remote or inline resources", () => {
  const js = readFileSync(join(assets, "explorer.js"), "utf8");
  assert.equal(js.match(/\.innerHTML\b/g).length, 1);
  for (const banned of ["outerHTML", "insertAdjacentHTML", "document.write", "eval(", "new Function", "setAttribute(\"style\"", "javascript:", "XMLHttpRequest", "import("]) {
    assert.ok(!js.includes(banned), banned);
  }
  const css = readFileSync(join(assets, "explorer.css"), "utf8");
  assert.ok(!/@import|url\(|@font-face/.test(css), "no external or font resources");
  const html = readFileSync(join(assets, "index.html"), "utf8");
  assert.ok(!/<style|style=|\son\w+=|<script(?![^>]*\ssrc=)/i.test(html), "inline code");
  const size = [js, css, html].reduce((n, s) => n + Buffer.byteLength(s), 0);
  assert.ok(size < 100 * 1024, `renderer is ${size} bytes`);
});

test("the attribute guard refuses handlers and inline styles", () => {
  assert.throws(() => x.h("a", { onclick: "alert(1)" }), /not allowed/);
  assert.throws(() => x.h("div", { style: "color:red" }), /not allowed/);
  assert.doesNotThrow(() => x.h("button", { on: { click() {} } }));
});

// ---- the live app against the fake DOM ------------------------------------

test("start renders the overview, follows the hash and moves focus with the page", () => {
  const { win, doc, app } = createWindow({ description: WEATHER });
  x.start(app, WEATHER, { window: win });
  assert.match(doc.title, /^Weather · Weather$/);
  assert.match(app.textContent, /Service errors/);
  win.setHash("#/op/example.weather%23GetCity/errors");
  assert.match(doc.title, /^GetCity/);
  assert.equal(doc.scrolledTo.id, "cx-errors");
  assert.equal(doc.activeElement.id, "cx-main");
  const current = app.querySelectorAll("a").filter((a) => a.getAttribute("aria-current") === "page");
  assert.equal(current.length, 1);
  assert.equal(current[0].getAttribute("href"), "#/op/example.weather%23GetCity");
  win.setHash("#/shape/example.weather%23Sky");
  assert.match(doc.title, /^Sky/);
  win.setHash("#/nowhere");
  assert.match(app.textContent, /Not found/);
});

test("a plain documentation fragment keeps the current page", () => {
  const { win, doc, app } = createWindow({ description: WEATHER, hash: "#/op/example.weather%23GetCity" });
  x.start(app, WEATHER, { window: win });
  const title = doc.title;
  win.setHash("#limits");
  assert.equal(doc.title, title);
  assert.doesNotMatch(app.textContent, /Not found|Unknown address/);
  win.setHash("#/nowhere");
  assert.match(app.textContent, /Not found/);
});

test("a failing panel cleanup leaves other cleanups and navigation working", () => {
  const { win, doc, app } = createWindow({ description: STREAMS, hash: "#/op/example.streams%23Watch" });
  const failures = [];
  win.console = { error: (_, error) => failures.push(error.message) };
  let cleaned = 0;
  const removeFirst = x.registerOperationPanel(() => () => { throw new Error("cleanup failed"); });
  const removeSecond = x.registerOperationPanel(() => () => { cleaned++; });
  try {
    x.start(app, STREAMS, { window: win });
    win.setHash("#/shape/example.streams%23Progress");
    assert.match(doc.title, /^Progress/);
    assert.deepEqual(failures, ["cleanup failed"]);
    assert.equal(cleaned, 1);
  } finally {
    removeFirst();
    removeSecond();
  }
});

test("search filters the sidebar, Escape clears it, Enter opens the first match", () => {
  const { win, doc, app } = createWindow({ description: WEATHER });
  x.start(app, WEATHER, { window: win });
  const search = app.querySelector(".cx-search");
  const links = () => app.querySelectorAll("a").filter((a) => a.className.includes("cx-nav-link")).length;
  const before = links();
  search.value = "ping";
  search.dispatch("input");
  assert.ok(links() < before && links() >= 1);
  assert.match(app.textContent, /Ping/);
  search.dispatch("keydown", { key: "Escape" });
  assert.equal(links(), before);
  search.value = "zzz";
  search.dispatch("input");
  assert.match(app.textContent, /No matches/);
  // "/" focuses the search box unless typing elsewhere.
  doc.dispatch("keydown", { key: "/", target: doc.body });
  assert.equal(doc.activeElement, search);
});

test("copy buttons copy the exact text they were rendered with", async () => {
  const { win, app } = createWindow({ description: WEATHER });
  x.start(app, WEATHER, { window: win });
  win.setHash("#/op/example.weather%23GetCity");
  const buttons = app.querySelectorAll("button").filter((b) => b.hasAttribute("data-copy"));
  assert.ok(buttons.length >= 4);
  buttons[0].dispatch("click");
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(win.navigator.clipboard.copied, [buttons[0].getAttribute("data-copy")]);
  assert.equal(buttons[0].textContent, "Copied");
});

test("boot falls back to describe.json when no script description is embedded", async () => {
  const { win, app } = createWindow({ description: undefined });
  let asked = null;
  win.fetch = async (url) => ((asked = url), { ok: true, json: async () => WEATHER });
  await x.boot(win);
  assert.equal(asked, "describe.json");
  assert.match(app.textContent, /Service errors/);
  const failing = createWindow({ description: undefined });
  failing.win.fetch = async () => ({ ok: false, status: 404 });
  await x.boot(failing.win);
  assert.match(failing.app.textContent, /Cannot load the API description: describe\.json: HTTP 404/);
  const manual = createWindow({ description: WEATHER });
  manual.app.setAttribute("data-manual", "");
  assert.equal(await x.boot(manual.win), null);
});

// ---- the extension hook ---------------------------------------------------

test("operation panels receive (operation, container, context) on operation pages only", () => {
  x.operationPanels.length = 0;
  const { win, app } = createWindow({ description: WEATHER });
  const calls = [];
  x.start(app, WEATHER, { window: win });
  const unregister = x.registerOperationPanel((operation, container, context) => {
    calls.push(operation.id);
    container.textContent = `try ${operation.name} with ${Object.keys(context.shapes).length} shapes`;
    assert.equal(context.route.kind, "op");
  });
  assert.deepEqual(calls, [], "not drawn on the overview");
  win.setHash("#/op/example.weather%23GetCity");
  assert.deepEqual(calls, ["example.weather#GetCity"]);
  assert.match(app.querySelector("#cx-panels").textContent, /try GetCity with \d+ shapes/);
  // Panels registered later still appear (the page redraws).
  x.registerOperationPanel((op, container) => (container.textContent = "second"));
  assert.match(app.querySelector("#cx-panels").textContent, /second/);
  win.setHash("#/shape/example.weather%23Sky");
  assert.equal(app.querySelector("#cx-panels"), null);
  unregister();
  win.setHash("#/op/example.weather%23GetCity");
  assert.ok(!app.textContent.includes("try GetCity"));
  x.operationPanels.length = 0;
});

test("a throwing panel is contained and reported; non-functions are refused", () => {
  x.operationPanels.length = 0;
  const { win, app } = createWindow({ description: WEATHER, hash: "#/op/example.weather%23GetCity" });
  x.start(app, WEATHER, { window: win });
  x.registerOperationPanel(() => {
    throw new Error("<b>boom</b>");
  });
  assert.match(app.querySelector("#cx-panels").textContent, /Panel failed: <b>boom<\/b>/);
  assert.match(app.textContent, /Request syntax/);
  assert.throws(() => x.registerOperationPanel("nope"), /function/);
  x.operationPanels.length = 0;
});

test("an operation states what the caller must hold, and the overview lists the permissions", () => {
  const m = x.index(PERMISSIONS);
  const query = textOf(x.operationView(m, "example.leyline#ExecuteQuery", null));
  assert.match(query, /Authorization/);
  for (const value of ["graph:read", "graph:write", "history:read", "target.history.historyId", "has target.history"]) {
    assert.ok(query.includes(value), value);
  }
  // A clause's own documentation is model Markdown, rendered in its Notes cell.
  assert.ok(htmlOf(x.operationView(m, "example.leyline#ExecuteQuery", null)).includes("<p>Only when the parsed query writes.</p>"));
  assert.ok(textOf(x.operationView(m, "example.leyline#GetUser", null)).includes("Requires no permission."));
  assert.match(textOf(x.operationView(m, "example.leyline#RestoreBackup", null)), /history module moves/);
  // Nothing declared, nothing said.
  assert.ok(!textOf(x.operationView(m, "example.leyline#Health", null)).includes("Authorization"));
  const overview = textOf(x.overviewView(m));
  assert.ok(overview.includes("organization:read"), "the server audience lists internal permissions");
  assert.ok(overview.includes("graph:view") && overview.includes("Deprecated alias of "));

  // The client audience names no internal permission.
  const external = x.index(PERMISSIONS_EXTERNAL);
  assert.match(htmlOf(x.operationView(external, "example.leyline#GetOrganization", null)), /Requires permissions internal to the service\./);
  assert.ok(!textOf(x.overviewView(external)).includes("organization:read"));
  // `requires none` keeps its reason, rendered as model Markdown after the
  // sentence; without one it says the sentence alone.
  const batch = x.operationView(external, "example.leyline#BatchGetGraphs", null);
  assert.match(textOf(batch), /Requires no permission\./);
  assert.match(htmlOf(batch), /Each graph requires <code>graph:read<\/code>\. The response reports inaccessible/);
  assert.ok(!textOf(x.operationView(external, "example.leyline#GetUser", null)).includes("Returns only"));
  // A listing narrowed only by an internal filter says so, naming nothing.
  const organizations = textOf(x.operationView(external, "example.leyline#ListOrganizations", null));
  assert.match(organizations, /Requires no permission\.[\s\S]*Returns only what the caller may see\./);
  assert.ok(!organizations.includes("organization:read"));
  // A pending clause's `///` is the server's, like its reason.
  assert.match(htmlOf(x.operationView(m, "example.leyline#RestoreBackup", null)), /<p>Restores are checked against the backup ledger.<\/p>/);
  assert.match(htmlOf(x.operationView(external, "example.leyline#CreateGraph", null)), /<code>graph:write<\/code>/);
});

test("an operation says which roles grant it, and the overview lists the roles", () => {
  // Leyline's permissions are internal: the client audience names the
  // roles and scopes that grant each operation, and no permission.
  const external = x.index(ROLES_EXTERNAL);
  const graph = textOf(x.operationView(external, "example.leyline#GetGraph", null));
  const html = htmlOf(x.operationView(external, "example.leyline#GetGraph", null));
  assert.doesNotMatch(html, /Requires permissions internal to the service\./);
  assert.ok(
    html.includes("Granted by <code>graphReader</code>, <code>graphWriter</code> or <code>graphAdmin</code> at <code>allGraphs</code> or <code>graph</code>."),
    html,
  );
  assert.ok(htmlOf(x.operationView(external, "example.leyline#CreateGraph", null)).includes(
    "Granted by <code>graphCreator</code> at <code>organization</code>; <code>graphAdmin</code> at <code>allGraphs</code>.",
  ));
  assert.ok(htmlOf(x.operationView(external, "example.leyline#GetGraphHistory", null)).includes("as the service decides"));
  assert.ok(!textOf(x.operationView(external, "example.leyline#ListRoles", null)).includes("Granted by"));
  const overview = textOf(x.overviewView(external));
  for (const value of ["Roles", "graphAdmin", "allHistories"]) assert.ok(overview.includes(value), value);
  for (const value of ["graph:read", "history:read", "organization:read"]) {
    assert.ok(!overview.includes(value), value);
    assert.ok(!graph.includes(value), value);
  }
  assert.ok(htmlOf(x.overviewView(external)).includes("graphReader</code> allows") && overview.includes("GetGraph"));
  assert.ok(overview.includes("returns only what it covers"));
  assert.ok(htmlOf(x.overviewView(external)).includes("granting or revoking <code>owner</code> requires holders of <code>owner</code>"));
  assert.ok(htmlOf(x.overviewView(external)).includes('href="#/op/example.leyline%23GetGraph"'));
  // The server audience lists what each role grants, internal permissions too.
  assert.ok(textOf(x.overviewView(x.index(ROLES))).includes("graph:read"));

  // A public role's public grants are shown; an internal role and scope are not.
  const notes = x.index(GRANTED_EXTERNAL);
  const roles = textOf(x.overviewView(notes));
  assert.ok(roles.includes("note:create") && roles.includes("Customers may also define roles"));
  assert.ok(!roles.includes("auditor") && !roles.includes("backOffice") && !roles.includes("note:purge"));
  const update = textOf(x.operationView(notes, "example.notes#UpdateNote", null));
  assert.ok(!update.includes("workspace:audit"));
  assert.ok(htmlOf(x.operationView(notes, "example.notes#UpdateNote", null)).includes("A permission internal to the service, when a condition on the input holds: granted by <code>owner</code> at <code>workspace</code>."));
  const server = textOf(x.overviewView(x.index(GRANTED)));
  assert.ok(server.includes("auditor") && server.includes("backOffice"));
});

test("mixed requirement lists retain the hidden-filter note without internal permission names", () => {
  const model = x.index(MIXED_FILTERS);
  for (const name of ["ListNotes", "ListAuditedNotes"]) {
    const view = x.operationView(model, `example.gaps#${name}`, null);
    const text = textOf(view);
    assert.ok(text.includes("workspace:read"));
    const html = htmlOf(view);
    assert.ok(html.includes("Returns only what the caller may see."));
    assert.ok(!html.includes("note:secretRead") && !html.includes("workspace:audit"));
  }
});

test("the test fixtures cover all goldens the generator ships", () => {
  // `schemas` holds Weather's description in the other schema modes, and
  // `upgrade` upgrade guides, Markdown with no description.
  const dirs = readdirSync(join(crate, "tests", "golden"))
    .filter((d) => d !== "site" && d !== "schemas" && d !== "upgrade")
    .sort();
  assert.deepEqual(dirs, [
    "catalog-external",
    "catalog-internal",
    "history-external",
    "history-internal",
    "links-external",
    "links-internal",
    "mixed-internal-filters",
    "permissions-external",
    "permissions-internal",
    "roles-granted-by-external",
    "roles-granted-by-internal",
    "roles-leyline-external",
    "roles-leyline-internal",
    "samples-external",
    "sender-external",
    "server-stream",
    "version-header-required",
    "versioned-external",
    "versioned-v1-external",
    "versioned-v2-external",
    "weather-external",
    "weather-internal",
  ].sort());
});

test("a single-release required-header overview explains its carrier and missing-release policy", () => {
  const m = x.index(VERSION_HEADER_REQUIRED);
  assert.equal(m.versions.releases.length, 1);
  const overview = textOf(x.overviewView(m)).replace(/\n/g, "");
  assert.ok(overview.includes("Example-Version"), overview);
  assert.ok(overview.includes("A request without it is refused with HTTP 400, except for a sender-signed operation, which is served at the current release."), overview);
});

test("a required-header overview explains the policy for multiple releases too", () => {
  const description = structuredClone(VERSIONED);
  description.versions.unversioned = "required";
  const overview = textOf(x.overviewView(x.index(description))).replace(/\n/g, "");
  assert.ok(overview.includes("A request without it is refused with HTTP 400"), overview);
});

test("the default single-release overview remains byte-identical", () => {
  assert.equal(WEATHER.versions.unversioned, "oldest");
  assert.equal(WEATHER.versions.releases.length, 1);
  // The overview emitted before adding the required-policy explanation.
  const html = htmlOf(x.overviewView(x.index(WEATHER)));
  assert.equal(createHash("sha256").update(html).digest("hex"), "beb91ea2e39a8907369af3428fc251e6da15b9e17742354db94be2016032f0f1");
});

test("an older release's reference says which release it documents and which is current", () => {
  const line = textOf(x.overviewView(x.index(VERSIONED_V1))).replace(/\n/g, "");
  assert.match(line, /This reference documents release v1; the current release is v4\./);
  const current = textOf(x.overviewView(x.index(VERSIONED))).replace(/\n/g, "");
  assert.match(current, /The current release is v4\./);
  assert.doesNotMatch(current, /This reference documents release/);
});

// Every route a description has: the overview, each operation, data
// type, resource and release page.
function routes(m) {
  return [
    { kind: "overview" },
    ...Object.keys(m.operations).map((id) => ({ kind: "op", id })),
    ...Object.keys(m.shapes).map((id) => ({ kind: "shape", id })),
    ...Object.keys(m.resources).map((id) => ({ kind: "resource", id })),
    ...m.releases.map((r) => ({ kind: "release", id: r.name })),
  ];
}

test("every page of an older release's reference names its release and links the current one", () => {
  for (const [description, banner] of [
    [VERSIONED_V1, "An older release. This reference documents release v1, which is supported until 2027-01-01. The current release is v4: see its reference."],
    [VERSIONED_V2, "An older release. This reference documents release v2. The current release is v4: see its reference."],
  ]) {
    const m = x.index(description);
    const pages = routes(m);
    assert.ok(pages.length > 20, `${pages.length} pages`);
    for (const route of pages) {
      const [first] = [x.pageFor(m, route, null).view].flat(Infinity).filter(Boolean);
      assert.equal(first.attrs.class, "cx-note cx-release-banner", `${route.kind} ${route.id}`);
      assert.equal(first.attrs.role, "note");
      assert.equal(textOf(first).replace(/\n/g, ""), banner);
      assert.deepEqual(elements(first, "a").map((a) => a.attrs.href), ["../v4/index.html"]);
    }
  }
  // The current release's reference has none.
  const current = x.index(VERSIONED);
  assert.equal(x.releaseBanner(current), null);
  for (const route of routes(current)) {
    assert.ok(!htmlOf(x.pageFor(current, route, null).view).includes("cx-release-banner"), `${route.kind} ${route.id}`);
  }
  assert.equal(x.releaseBanner(x.index(WEATHER)), null);
});

test("a release's directory is named as the generator names it", () => {
  // The same table as the generator's `release_directory` test.
  for (const [name, directory] of [
    ["v2", "v2"],
    ["2026-09-04", "2026-09-04"],
    ["1.0+build", "1.0+build"],
    ["2026<img/src=x>?#q:*|\"_", "2026_3Cimg_2Fsrc_3Dx_3E_3F_23q_3A_2A_7C_22_5F"],
    ["con", "_63on"],
    ["Com1.x", "_43om1.x"],
    ["COM0", "_43OM0"],
    ["lpt0.x", "_6Cpt0.x"],
    [".hidden.", "_2Ehidden_2E"],
    ["x](https://example.com)", "x_5D_28https_3A_2F_2Fexample.com_29"],
    ["v3/../../evil`*", "v3_2F.._2F.._2Fevil_60_2A"],
    ["r".repeat(150) + "a", "rrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrr~c6273117e8b0b0ec"],
    ["_".repeat(50), "_5F_5F_5F_5F_5F_5F_5F_5F_5F_5F_5F_5F_5F_5F_5F_5F_5F_5F_5F_5F_5F_5F_5F_5F_5F_5F_5F_5F_5F_5F_5F_5F_5F_5F_~aa349eb153134bb3"],
  ]) {
    assert.equal(x.releaseDirectory(name), directory, name);
  }
});

test("XSS: the release notice shows release names and a sunset as text, linking only the escaped directory", () => {
  const hostile = structuredClone(VERSIONED_V1);
  const older = `${PAYLOAD}[v1](javascript:alert(1))`;
  const newest = `"><svg onload=alert(1)>../x`;
  hostile.service.version = older;
  hostile.versions.current = newest;
  const releases = hostile.versions.releases;
  releases[0].name = older;
  releases[0].sunset = `<b>2027</b>${PAYLOAD}`;
  releases[releases.length - 1].name = newest;
  const m = x.index(hostile);
  for (const route of routes(m)) {
    const view = x.pageFor(m, route, null).view;
    const [first] = [view].flat(Infinity).filter(Boolean);
    assert.ok(textOf(first).includes(older) && textOf(first).includes(newest) && textOf(first).includes(`<b>2027</b>${PAYLOAD}`), textOf(first));
    assert.deepEqual(elements(first, "a").map((a) => a.attrs.href), [`../${x.releaseDirectory(newest)}/index.html`]);
    assert.match(x.releaseDirectory(newest), /^[A-Za-z0-9._+-]+$/);
    const serial = x.toHTML(stripHtml(first));
    assert.ok(!/<img|<script|<b>|<svg/i.test(serial), serial);
  }
});

test("the DOM boot path draws the release notice on every page", () => {
  const { win, app } = createWindow({ description: VERSIONED_V1 });
  x.start(app, VERSIONED_V1, { window: win });
  assert.ok(app.textContent.includes("This reference documents release v1, which is supported until 2027-01-01"), app.textContent.slice(0, 300));
  win.setHash("#/op/example.shop%23GetItem");
  assert.ok(app.textContent.includes("An older release."), app.textContent.slice(0, 300));
  const link = app.querySelectorAll("a").filter((a) => a.getAttribute("href") === "../v4/index.html");
  assert.equal(link.length, 1);
});

test("doc links become hash routes to the page for their id", () => {
  const m = x.index(LINKS_EXTERNAL);
  const overview = htmlOf(x.overviewView(m));
  const anchor = (route, id, label) => `<a href="${route}" data-crucible-ref="${id}">${label}</a>`;
  const opAnchor = (route, id, label) => `<a href="${route}" data-crucible-ref="${id}" data-crucible-operation="example.links#GetWidget">${label}</a>`;
  assert.ok(overview.includes(anchor("#/op/example.links%23GetWidget", "example.links#GetWidget", "the read call")), overview);
  assert.ok(overview.includes(anchor("#/shape/example.links%23Widget", "example.links#Widget", "Widget")), overview);
  // A member or enum value opens its type's page.
  assert.ok(overview.includes(anchor("#/shape/example.links%23Widget", "example.links#Widget$name", "Widget.name")), overview);
  assert.ok(overview.includes(anchor("#/shape/example.links%23Color", "example.links#Color$RED", "Color.RED")), overview);
  assert.ok(overview.includes(anchor("#/resource/example.links%23Gadget", "example.links#Gadget", "Gadget")), overview);
  assert.ok(overview.includes(anchor("#/", "example.links#Links", "Links")), overview);
  // Internal API is plain text in the external reference.
  assert.ok(overview.includes("Internal: Reveal and Secret."), overview);
  // An operation's input and output members open its request and response.
  const get = htmlOf(x.operationView(m, "example.links#GetWidget", null));
  assert.ok(get.includes(opAnchor("#/op/example.links%23GetWidget/request", "example.links#GetWidgetInput$widgetId", "GetWidget.widgetId")), get);
  assert.ok(get.includes(opAnchor("#/op/example.links%23GetWidget/response", "example.links#GetWidgetOutput$widget", "GetWidget.widget")), get);
  assert.equal(x.parseRoute("#/op/example.links%23GetWidget/request").section, "request");
  // Member docs and enum value docs link too.
  assert.ok(htmlOf(x.shapeView(m, "example.links#Color")).includes(anchor("#/shape/example.links%23Color", "example.links#Color$BLUE", "Color.BLUE")));
  // The internal reference links internal API.
  const internal = htmlOf(x.overviewView(x.index(LINKS)));
  assert.ok(internal.includes(anchor("#/op/example.links%23Reveal", "example.links#Reveal", "Reveal")), internal);
});

test("a doc link to an id the description lacks keeps no address", () => {
  const m = x.index(LINKS_EXTERNAL);
  assert.equal(x.refHref(m, "example.links#Secret"), null);
  assert.equal(x.refHref(m, "example.links#Secret$value"), null);
  const node = x.rich('<p><a data-crucible-ref="example.links#Secret">Secret</a></p>', m);
  assert.equal(node.html, '<p><a data-crucible-ref="example.links#Secret">Secret</a></p>');
  // Without the model, as an extension may call it, the html is unchanged.
  assert.equal(x.rich('<a data-crucible-ref="example.links#Widget">W</a>').html, '<a data-crucible-ref="example.links#Widget">W</a>');
  // The route is built from the encoded id, never raw markup.
  const hostile = x.rich('<a data-crucible-ref="example.links#Widget&quot;&gt;&lt;script&gt;">W</a>', m);
  assert.ok(!hostile.html.includes("<script>") && !hostile.html.includes('href="#'), hostile.html);
});

test("an operation member link opens the operation it names, though operations share the structure", () => {
  const description = structuredClone(LINKS_EXTERNAL);
  // A second operation with GetWidget's input: the link's operation decides.
  description.operations["example.links#AnotherGet"] = { ...description.operations["example.links#GetWidget"], id: "example.links#AnotherGet", name: "AnotherGet" };
  const m = x.index(description);
  assert.equal(x.refHref(m, "example.links#GetWidgetInput$widgetId", "example.links#GetWidget"), "#/op/example.links%23GetWidget/request");
  assert.equal(x.refHref(m, "example.links#GetWidgetInput$widgetId", "example.links#AnotherGet"), "#/op/example.links%23AnotherGet/request");
  const html = x.rich('<a data-crucible-ref="example.links#GetWidgetInput$widgetId" data-crucible-operation="example.links#GetWidget">w</a>', m).html;
  assert.equal(html, '<a href="#/op/example.links%23GetWidget/request" data-crucible-ref="example.links#GetWidgetInput$widgetId" data-crucible-operation="example.links#GetWidget">w</a>');
});

// ---- release history (decisions 77 and 78) -------------------------------

test("history badges date each element and link its release's changelog", () => {
  const m = x.index(HISTORY_EXTERNAL);
  const get = htmlOf(x.operationView(m, "example.history#GetItem", null));
  assert.ok(get.includes('<a class="cx-badge cx-changed" href="#/release/v3">Changed in v3</a>'), get);
  const size = x.shapeView(m, "example.history#Size");
  const sizeHtml = htmlOf(size);
  assert.ok(sizeHtml.includes('<a class="cx-badge cx-changed" href="#/release/v2">Changed in v2</a>'), sizeHtml);
  assert.ok(sizeHtml.includes('<a class="cx-badge cx-added" href="#/release/v3">Added in v3</a>'), sizeHtml);
  // A member a reshape hides from older clients says so.
  assert.ok(textOf(size).includes("Not in v1"), textOf(size));
  assert.ok(htmlOf(x.shapeView(m, "example.history#Kind")).includes(">Added in v2</a>"));
  // Something older than every supported release carries no badge.
  assert.ok(!htmlOf(x.shapeView(m, "example.history#Names")).includes("cx-added"));
  // A new error is dated where an operation lists it.
  assert.ok(htmlOf(x.operationView(m, "example.history#GetItem", null)).includes(">Added in v3</a>"));
});

test("@since is the fallback for an element older than every release", () => {
  const description = structuredClone(HISTORY_EXTERNAL);
  const op = description.operations["example.history#DeleteItem"];
  op.notes.since = "2019";
  const m = x.index(description);
  assert.ok(!textOf(x.operationView(m, "example.history#DeleteItem", null)).includes("Since"));
  op.history.added = null;
  assert.ok(textOf(x.operationView(x.index(description), "example.history#DeleteItem", null)).includes("Since"));
});

test("each release has a changelog of its changes and what older clients see", () => {
  const m = x.index(HISTORY_EXTERNAL);
  assert.deepEqual(m.releases.map((r) => r.name), ["v1", "v2", "v3"]);
  const v1 = textOf(x.releaseView(m, "v1"));
  assert.ok(v1.includes("The oldest supported release.") && v1.includes("2027-01-01"), v1);
  assert.ok(v1.includes("PingItems"), "retired operations");
  assert.ok(htmlOf(x.releaseView(m, "v1")).includes("v1 is served until the end of 2026."), "sunset documentation");
  const v2 = x.releaseView(m, "v2");
  const v2Text = textOf(v2);
  for (const expected of ["Renamed ", "GetItemOutput.title", " call it ", "name", "the service uses ", "20", "Added ", "HUGE", "LARGE", "Reshaped ", "width", "height", "area", "Retyped ", "by the service's hook.", "Changed how ", "ordering"]) {
    assert.ok(v2Text.includes(expected), `v2: ${expected}`);
  }
  // A member the change names links to the page that has it.
  assert.ok(htmlOf(v2).includes('<a href="#/op/example.history%23GetItem/response"><code>GetItemOutput.title</code></a>'), htmlOf(v2));
  const v3 = textOf(x.releaseView(m, "v3"));
  for (const expected of ["Moved ", "GET /things/{id}", "GET /items/{id}", "ItemGone", "ItemNotFound", "fills it in", "by a declared conversion.", "Removed ", "CountItems", "GET /count"]) {
    assert.ok(v3.includes(expected), `v3: ${expected}`);
  }
  // The overview lists the releases and the header that carries them.
  const overview = textOf(x.overviewView(m));
  assert.ok(overview.includes("Crucible-Version") && overview.includes("Current"), overview);
  assert.match(textOf(x.releaseView(m, "v9")), /No release v9\./);
});

test("the external reference leaves out the steps on internal API", () => {
  const internal = x.index(HISTORY);
  const external = x.index(HISTORY_EXTERNAL);
  const all = (m) => m.releases.map((r) => textOf(x.releaseView(m, r.name))).join("\n");
  assert.ok(all(internal).includes("Audit") && all(internal).includes("secret"));
  assert.ok(!all(external).includes("Audit") && !all(external).includes("secret"));
});

test("releases are routes, a sidebar group and searchable", () => {
  assert.deepEqual(x.parseRoute("#/release/v2"), { kind: "release", id: "v2", section: null });
  assert.equal(x.href("release", "2026-10-01+rc"), "#/release/2026-10-01%2Brc");
  const m = x.index(HISTORY_EXTERNAL);
  const groups = x.navigation(m);
  assert.equal(groups.at(-1).label, "Releases");
  assert.deepEqual(groups.at(-1).entries.map((e) => e.id), ["v1", "v2", "v3"]);
  assert.deepEqual(x.filterNavigation(groups, "v2").flatMap((g) => g.entries.map((e) => e.id)), ["v2"]);
  assert.equal(x.pageFor(m, x.parseRoute("#/release/v3"), null).title, "Release v3");
  // A description without releases has no such group, and no section on the overview.
  const plain = structuredClone(HISTORY_EXTERNAL);
  plain.versions = null;
  const pm = x.index(plain);
  assert.ok(!x.navigation(pm).some((g) => g.kind === "releases"));
  assert.ok(!textOf(x.overviewView(pm)).includes("Crucible-Version"));
});

test("the e2e versioned service's reference renders its releases", () => {
  const m = x.index(VERSIONED);
  assert.deepEqual(m.releases.map((r) => r.name), ["v1", "v2", "v3", "v4"]);
  const v3 = textOf(x.releaseView(m, "v3"));
  assert.ok(v3.includes("Reshaped ") && v3.includes("Removed ") && v3.includes("CountItems"), v3);
  // v4 retyped a label's size: v3 clients read the number it was.
  const v4 = textOf(x.releaseView(m, "v4"));
  assert.ok(v4.includes("Retyped ") && v4.includes("Label.size") && v4.includes("integer"), v4);
  assert.ok(textOf(x.releaseView(m, "v1")).includes("2027-01-01"));
});

test("the DOM boot path draws release pages", () => {
  const { win, doc, app } = createWindow({ description: HISTORY_EXTERNAL });
  x.start(app, HISTORY_EXTERNAL, { window: win });
  win.setHash("#/release/v2");
  assert.ok(app.textContent.includes("Reshaped"), app.textContent.slice(0, 200));
  assert.equal(doc.title, "Release v2 · Shop");
});
