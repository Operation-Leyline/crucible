package example.clearable;

import com.google.gson.JsonObject;
import example.clearable.model.Details;
import example.clearable.model.Selection;
import example.clearable.model.UpdateInput;

public final class ClearableTest {
  public static void main(String[] args) {
    var config = new ClientConfig();
    config.endpoint = args[0];
    config.maxAttempts = 1;
    var client = new NotesClient(config);

    client.update();
    var builder = UpdateInput.builder().description("before-clear").clearDescription();
    client.update(builder.build());
    client.update(builder.description("set").build());
    client.update(b -> b.other("keep"));

    var document = new JsonObject();
    document.addProperty("name", "set");
    client.setDocument();
    client.setDocument(b -> b.clearValue());
    client.setDocument(b -> b.value(document));
    client.setStructure();
    client.setStructure(b -> b.clearValue());
    client.setStructure(b -> b.value(Details.builder().name("set").build()));
    client.setUnion();
    client.setUnion(b -> b.clearValue());
    client.setUnion(b -> b.value(Selection.builder().text("set").build()));
  }
}
