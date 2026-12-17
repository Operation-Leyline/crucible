import assert from "node:assert/strict";
import { test } from "node:test";
import { contentSha256 } from "./generated/src/index.js";

const digestHeader = "x-amz-content-sha256";
const emptyDigest = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

function legacyFirefoxRequest(method: string, body?: BodyInit): Request {
  const request = new Request("https://example.test", { method, body });
  return Object.defineProperty(request, "body", { value: undefined });
}

for (const method of ["GET", "HEAD", "DELETE"]) {
  test(`a bodiless ${method} passes through unsigned when Request.body is unavailable`, async () => {
    const request = legacyFirefoxRequest(method);
    const response = new Response(null);
    assert.equal(await contentSha256(request, async outgoing => {
      assert.equal(outgoing, request);
      assert.equal(outgoing.headers.has(digestHeader), false);
      return response;
    }), response);
  });
}

for (const method of ["DELETE", "POST"]) {
  test(`a JSON ${method} keeps its exact body and digest when Request.body is unavailable`, async () => {
    const json = '{ "name": "Zürich" }';
    const request = legacyFirefoxRequest(method, json);
    request.headers.set("content-type", "application/json");
    const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(json)));
    const expected = Array.from(digest, byte => byte.toString(16).padStart(2, "0")).join("");
    await contentSha256(request, async outgoing => {
      assert.equal(outgoing.method, method);
      assert.equal(outgoing.headers.get("content-type"), "application/json");
      assert.equal(outgoing.headers.get(digestHeader), expected);
      assert.equal(await outgoing.text(), json);
      return new Response(null);
    });
  });
}

test("a bodiless POST signs the empty digest and keeps a null body when Request.body is unavailable", async () => {
  await contentSha256(legacyFirefoxRequest("POST"), async outgoing => {
    assert.equal(outgoing.headers.get(digestHeader), emptyDigest);
    assert.equal(outgoing.body, null);
    return new Response(null);
  });
});

for (const [method, digest] of [["DELETE", null], ["POST", emptyDigest]] as const) {
  test(`an explicit empty ${method} body is still readable downstream`, async () => {
    await contentSha256(legacyFirefoxRequest(method, ""), async outgoing => {
      assert.equal(outgoing.headers.get(digestHeader), digest);
      assert.equal(await outgoing.text(), "");
      return new Response(null);
    });
  });
}
