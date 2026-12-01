// The generated TypeScript client against the generated Rust server, over
// real HTTP. tools/test-e2e.sh builds both from the weather fixture, starts
// the server and sets WEATHER_URL.
import assert from "node:assert/strict";
import { test } from "node:test";

import {
  ConflictError,
  NotFoundError,
  PreciseDate,
  ThrottlingError,
  ValidationError,
  WeatherClient,
} from "../generated/weather-ts/src/index.js";

const endpoint = process.env.WEATHER_URL;
if (!endpoint) throw new Error("WEATHER_URL is not set: run tools/test-e2e.sh");

const client = new WeatherClient({ endpoint, retry: { maxAttempts: 3, baseDelayMs: 1, maxDelayMs: 5 } });
const unique = (prefix: string) => `${prefix}-${Math.random().toString(36).slice(2, 10)}`;

test("a created city reads back with every member intact", async () => {
  const name = unique("oslo");
  const created = await client.createCity({
    name,
    expectedRevision: 7n,
    location: { coordinates: { latitude: 59.9, longitude: 10.7 } },
  });
  assert.match(created.city.id, /^c-\d{8}$/);
  assert.equal(created.city.population, 7n, "a header member reached the server");
  assert.ok(created.city.updatedAt instanceof Date, "date-time body timestamp");
  assert.ok(created.city.createdAt instanceof Date, "epoch-seconds body timestamp");
  assert.equal(created.city.createdAt!.getTime(), created.city.updatedAt!.getTime());

  const at = new Date("2026-10-01T12:30:00Z");
  const read = await client.getCity({ cityId: created.city.id, at });
  assert.equal(read.city.name, name);
  assert.equal(read.requestId, "req-from-server", "a response header member");
  assert.deepEqual(read.forecast, { clear: { at: "2026-10-01T12:30:00+00:00" } }, "a query timestamp, a map, a document");
});

test("timestamps keep their sub-millisecond digits across the wire", async () => {
  const created = await client.createCity({ name: unique("tromso") });
  const { updatedAt, createdAt } = created.city;
  assert.ok(updatedAt instanceof PreciseDate && createdAt instanceof PreciseDate);
  // The server stamps both members with one instant to the nanosecond; one is
  // RFC 3339 text and the other a decimal number, and neither is a float.
  assert.ok(updatedAt.equals(createdAt), `${updatedAt.toISOString()} vs ${createdAt.toISOString()}`);

  const at = PreciseDate.fromEpochMicros(1790857800_123456n);
  const read = await client.getCity({ cityId: created.city.id, at });
  assert.deepEqual(read.forecast, { clear: { at: "2026-10-01T12:30:00.123456+00:00" } }, "a microsecond query timestamp reached the server");
  assert.ok((read.city.updatedAt as PreciseDate).equals(updatedAt), "and the stored instant reads back unchanged");
});

test("a response timestamp decodes to the exact sub-millisecond instant the server wrote", async () => {
  // The real service stamps the clock, so a stub transport returns a known instant:
  // 123456789 ns past the second, in both wire forms. A decoder that cut the
  // digits to milliseconds or microseconds fails the exact checks below.
  const body = '{"city":{"id":"c-1","name":"x","updatedAt":"2026-10-01T12:30:00.123456789Z","createdAt":1790857800.123456789}}';
  const stub = new WeatherClient({
    endpoint: "https://weather.example",
    fetch: async () => new Response(body, { headers: { "content-type": "application/json" } }),
  });
  const { city } = await stub.createCity({ name: "x" });
  for (const value of [city.updatedAt, city.createdAt]) {
    assert.ok(value instanceof PreciseDate);
    assert.equal(value.getEpochNanos(), 1790857800_123456789n);
    assert.equal(value.toISOString(), "2026-10-01T12:30:00.123456789Z");
  }
});

test("resending an explicit idempotency token replays the first call", async () => {
  const input = { name: unique("bergen"), clientToken: crypto.randomUUID() };
  const first = await client.createCity(input);
  const second = await client.createCity(input);
  assert.equal(second.city.id, first.city.id);
});

test("reusing a tokenless input starts a new call without changing the input", async () => {
  const name = unique("bergen");
  const input = { name };
  await client.createCity(input);
  assert.deepEqual(input, { name });

  const conflict = await client.createCity(input).catch(error => error);
  assert.ok(conflict instanceof ConflictError);
  assert.equal(conflict.$metadata.status, 409);
  assert.match(conflict.message, /exists/);
  assert.deepEqual(input, { name });
});

test("a modelled error arrives as its class", async () => {
  const name = unique("tromso");
  await client.createCity({ name });
  const conflict = await client.createCity({ name }).catch(e => e);
  assert.ok(conflict instanceof ConflictError);
  assert.equal(conflict.$metadata.status, 409);
  assert.match(conflict.message, /exists/);

  const missing = await client.getCity({ cityId: "c-99999999" }).catch(e => e);
  assert.ok(missing instanceof NotFoundError);
  assert.equal(missing.resourceId, "c-99999999");
});

test("a broken constraint is a validation error naming the member", async () => {
  const error = await client.createCity({ name: "x".repeat(41) }).catch(e => e);
  assert.ok(error instanceof ValidationError, String(error));
  assert.equal(error.$metadata.status, 400);
  assert.deepEqual(error.fieldList, [{ path: "name", message: "length must be at most 40" }]);
});

test("labels and query parameters are validated too", async () => {
  const badLabel = await client.getCity({ cityId: "nope" }).catch(e => e);
  assert.ok(badLabel instanceof ValidationError);
  assert.equal(badLabel.fieldList?.[0]?.path, "cityId");

  const badRange = await client.listCities({ maxResults: 0 }).catch(e => e);
  assert.ok(badRange instanceof ValidationError);
  assert.equal(badRange.fieldList?.[0]?.path, "maxResults");
});

test("a union with two members set is refused before dispatch", async () => {
  const location = { coordinates: { latitude: 1, longitude: 2 }, unknown: {} } as never;
  const error = await client.createCity({ name: unique("two"), location }).catch(e => e);
  assert.ok(error instanceof TypeError, String(error));
});

test("pagination walks every page; list query parameters repeat", async () => {
  const names = [unique("p"), unique("p"), unique("p")];
  for (const name of names) await client.createCity({ name });
  const seen: string[] = [];
  for await (const page of client.paginateListCities({ maxResults: 2 })) {
    assert.ok(page.cities.length <= 2);
    seen.push(...page.cities.map(city => city.name));
  }
  for (const name of names) assert.ok(seen.includes(name), `${name} missing`);

  const filtered = await client.listCities({ tags: [names[1]] });
  assert.deepEqual(filtered.cities.map(city => city.name), [names[1]]);
});

test("throttling is retried, then surfaces with its header member", async () => {
  const key = unique("throttle");
  await client.ping({ headers: { "x-fail-times": "2", "x-fail-key": key } });

  const stubborn = unique("throttle");
  const error = await client.ping({ headers: { "x-fail-times": "9", "x-fail-key": stubborn } }).catch(e => e);
  assert.ok(error instanceof ThrottlingError, String(error));
  assert.equal(error.retryAfter, 0);
});

test("an operation with empty input and output round-trips", async () => {
  assert.deepEqual(await client.status(), {});
});

test("a photo travels as raw bytes both ways", async () => {
  const { city } = await client.createCity({ name: unique("alta") });
  const photo = new Uint8Array([0xff, 0xd8, ...new TextEncoder().encode('{"looks":"like json"}'), 0x00, 0x80]);
  const stored = await client.putCityPhoto({ cityId: city.id, caption: "aurora", photo });
  assert.equal(stored.photo.size, photo.length);
  assert.deepEqual(stored.photo.thumbnail, photo.slice(0, 8), "base64 in JSON");

  const read = await client.getCityPhoto({ cityId: city.id });
  assert.deepEqual(read.photo, photo);
  assert.equal(read.caption, "aurora");

  const tooLong = await client.putCityPhoto({ cityId: city.id, photo: new Uint8Array(4097) }).catch(e => e);
  assert.ok(tooLong instanceof ValidationError);
  assert.equal(tooLong.fieldList?.[0]?.path, "photo");
});
