package example.clearable

import example.clearable.model.Details
import example.clearable.model.Selection
import example.clearable.model.UpdateInput
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put

fun main(args: Array<String>) = runBlocking {
    val client = NotesClient(ClientConfig(endpoint = args[0], maxAttempts = 1))
    try {
        client.update()
        val builder = UpdateInput.Builder().apply {
            description = "before-clear"
            clearDescription()
        }
        client.update(builder.build())
        builder.description = "set"
        client.update(builder.build())
        client.update { other = "keep" }

        client.setDocument()
        client.setDocument { clearValue() }
        client.setDocument { value = buildJsonObject { put("name", "set") } }
        client.setStructure()
        client.setStructure { clearValue() }
        client.setStructure { value = Details { name = "set" } }
        client.setUnion()
        client.setUnion { clearValue() }
        client.setUnion { value = Selection.Text("set") }
    } finally {
        client.close()
    }
}
