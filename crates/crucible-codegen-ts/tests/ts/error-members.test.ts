import assert from "node:assert/strict";
import { test } from "node:test";
import { BlobProblem, ErrorMembersClient, NestedProblem } from "./generated/error-members/src/index.js";
import type { BlobProblemFields, BlobProblemFields2, NestedProblemFields } from "./generated/error-members/src/index.js";

test("embedded error fields are ordinary models in responses and exceptions", async () => {
  const blob = { data: "AAH/" };
  const details = { envelope: blob, entries: [blob], mapping: { key: blob }, next: { envelope: blob } };
  const expectedBlob: BlobProblemFields2 = { data: new Uint8Array([0, 1, 255]) };
  const label: BlobProblemFields = { label: "keeps its model name" };

  const checkFields = (problem: NestedProblemFields) => {
    for (const entry of [problem.envelope, problem.entries?.[0], problem.mapping?.key, problem.next?.envelope]) {
      assert(entry !== undefined);
      assert(!(entry instanceof BlobProblem));
      assert.deepEqual(entry, expectedBlob);
    }
  };

  const success = new ErrorMembersClient({
    endpoint: "https://example.test",
    fetch: async () => Response.json({ details, label }),
  });
  const output = await success.read();
  assert.deepEqual(output.label, label);
  checkFields(output.details);

  const failure = new ErrorMembersClient({
    endpoint: "https://example.test",
    fetch: async () => Response.json(details, { status: 422, headers: { "x-crucible-error": "NestedProblem" } }),
  });
  await assert.rejects(failure.read(), error => {
    assert(error instanceof NestedProblem);
    checkFields(error);
    return true;
  });

  const rawFailure = new ErrorMembersClient({
    endpoint: "https://example.test",
    fetch: async () => new Response(new Uint8Array([0, 1, 255]), {
      status: 400,
      headers: { "x-crucible-error": "BlobProblem", "content-type": "application/octet-stream" },
    }),
  });
  await assert.rejects(rawFailure.read(), error => {
    assert(error instanceof BlobProblem);
    assert.deepEqual(error.data, expectedBlob.data);
    return true;
  });
});
