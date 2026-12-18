import { NotesClient } from "@example/weather";
import type * as models from "@example/weather";

// The client sends Crucible-Version: 1 on every request.
const client = new NotesClient({ endpoint: process.env.NOTES_ENDPOINT });

// Placeholder values from the model's example "Clear description": replace them with your own before running.
const input: models.ClearInput = {
  description: null,
  other: "keep",
};

await client.clear(input);
