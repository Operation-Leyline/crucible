using System.Text.Json.Nodes;
using Example.Clearable;
using Example.Clearable.Models;

using var client = new NotesClient(new ClientConfig { Endpoint = args[0], MaxAttempts = 1 });
var input = new UpdateInput();
await client.UpdateAsync(input);
input.Description = "before-clear";
input.ClearDescription();
if (!input.DescriptionPresence.IsNull || input.OtherPresence.IsSet)
    throw new InvalidOperationException("Clear must mark only the selected member as null.");
await client.UpdateAsync(input);
input.Description = "set";
await client.UpdateAsync(input);
await client.UpdateAsync(new UpdateInput { Other = "keep" });

var document = new SetDocumentInput();
await client.SetDocumentAsync(document);
document.ClearValue();
await client.SetDocumentAsync(document);
document.Value = new JsonObject { ["name"] = "set" };
await client.SetDocumentAsync(document);
var structure = new SetStructureInput();
await client.SetStructureAsync(structure);
structure.ClearValue();
await client.SetStructureAsync(structure);
structure.Value = new Details { Name = "set" };
await client.SetStructureAsync(structure);
var union = new SetUnionInput();
await client.SetUnionAsync(union);
union.ClearValue();
await client.SetUnionAsync(union);
union.Value = new Selection { Text = "set" };
await client.SetUnionAsync(union);
