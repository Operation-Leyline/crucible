import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonNull;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import com.google.gson.JsonPrimitive;
import com.google.gson.Strictness;
import com.google.gson.stream.JsonReader;
import java.io.BufferedInputStream;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.StringReader;
import java.net.http.HttpHeaders;
import java.net.http.HttpTimeoutException;
import java.nio.ByteBuffer;
import java.nio.charset.CharacterCodingException;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Iterator;
import java.util.List;
import java.util.NoSuchElementException;
import java.util.concurrent.CancellationException;
import java.util.concurrent.Future;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.function.Function;

/**
 * An owned response with one blocking consumer. Use try-with-resources even if never iterated.
 *
 * @param <T> the modeled item type
 */
public final class ResponseStream<T> implements Iterator<T>, AutoCloseable {
  /**
   * Opening HTTP metadata.
   *
   * @param status the HTTP status code
   * @param headers the HTTP response headers
   */
  public record Metadata(int status, HttpHeaders headers) {}

  interface LateError {
    ServiceError decode(String name, int status, JsonObject fields, byte[] data);
  }

  private final Metadata metadata;
  private final InputStream input;
  private final int limit;
  private final long expires;
  private final Function<JsonElement, T> decode;
  private final LateError decodeError;
  private final AtomicBoolean reading = new AtomicBoolean();
  private boolean finished;
  private RuntimeException failure;
  private Future<?> deadline;
  private T next;
  private final ByteArrayOutputStream line = new ByteArrayOutputStream();
  private final StringBuilder data = new StringBuilder();
  private String event = "";
  private int frameBytes, crBytes;
  private boolean skipLf, first = true, terminal;
  private ServiceError terminalError;

  ResponseStream(int status, HttpHeaders headers, InputStream input, int limit, long remaining,
      Function<JsonElement, T> decode, LateError decodeError) {
    this.metadata = new Metadata(status, headers);
    this.input = new BufferedInputStream(input);
    this.limit = limit;
    this.expires = System.nanoTime() + remaining;
    this.decode = decode;
    this.decodeError = decodeError;
    synchronized (this) {
      deadline = ClientRuntime.streamDeadline(this::expire, remaining);
    }
  }

  /**
   * Provides the opening HTTP metadata.
   *
   * @return the opening HTTP metadata
   */
  public Metadata metadata() { return metadata; }

  /** Releases the response and interrupts a pending read. */
  @Override public void close() { finish(new CancellationException("response stream closed")); }

  private void expire() {
    finish(new NetworkError(new HttpTimeoutException("request deadline exceeded")));
  }

  private void finish(RuntimeException error) {
    synchronized (this) {
      if (finished) return;
      finished = true;
      failure = error;
      next = null;
      deadline.cancel(false);
    }
    closeBody(input);
  }

  static void closeBody(InputStream body) {
    if (body != null) try { body.close(); } catch (IOException | RuntimeException ignored) {}
  }

  static void requireProfile(HttpHeaders headers) {
    List<String> types = headers.allValues("content-type");
    if (types.size() != 1) throw protocol("expected Crucible SSE profile");
    List<String> parts = mediaParts(types.get(0));
    if (!parts.get(0).strip().equalsIgnoreCase("text/event-stream")) throw protocol("expected Crucible SSE profile");
    boolean profile = false, charset = false;
    for (int i = 1; i < parts.size(); i++) {
      String[] parameter = parts.get(i).split("=", 2);
      if (parameter.length != 2) throw protocol("invalid stream media parameter");
      String key = parameter[0].strip();
      String value = mediaParameter(parameter[1].strip());
      if (key.equalsIgnoreCase("crucible-stream")) {
        if (profile || !value.equals("1")) throw protocol("invalid Crucible stream profile");
        profile = true;
      } else if (key.equalsIgnoreCase("charset")) {
        if (charset || !value.equalsIgnoreCase("utf-8")) throw protocol("invalid stream charset");
        charset = true;
      }
    }
    if (!profile) throw protocol("missing Crucible stream profile");
    var encodings = headers.allValues("content-encoding");
    if (!encodings.isEmpty() && (encodings.size() != 1 || !encodings.get(0).equalsIgnoreCase("identity")))
      throw protocol("encoded response streams are unsupported");
  }

  private static List<String> mediaParts(String value) {
    var parts = new ArrayList<String>();
    int start = 0;
    boolean quoted = false;
    for (int i = 0; i < value.length(); i++) {
      char c = value.charAt(i);
      if (quoted && c == '\\') {
        i++;
      } else if (c == '"') {
        quoted = !quoted;
      } else if (!quoted && c == ';') {
        parts.add(value.substring(start, i));
        start = i + 1;
      }
    }
    if (quoted) throw protocol("unterminated stream media parameter");
    parts.add(value.substring(start));
    return parts;
  }

  private static String mediaParameter(String value) {
    if (!value.startsWith("\"")) return value;
    if (value.length() < 2 || !value.endsWith("\"")) throw protocol("invalid quoted stream media parameter");
    var unquoted = new StringBuilder();
    int end = value.length() - 1;
    for (int i = 1; i < end; i++) {
      char c = value.charAt(i);
      if (c == '\\' && i + 1 < end) c = value.charAt(++i);
      else if (c == '"') throw protocol("invalid quoted stream media parameter");
      unquoted.append(c);
    }
    return unquoted.toString();
  }

  /** Discards malformed or oversized contents while leaving classification to HTTP metadata. */
  static byte[] openingBody(InputStream input, HttpHeaders headers, int limit) throws IOException {
    byte[] wire = bounded(input, limit);
    if (wire == null) return null;
    var encodings = headers.allValues("content-encoding");
    if (encodings.isEmpty()) return wire;
    if (encodings.size() != 1) return null;
    return StreamCompression.decode(wire, encodings.get(0).strip().toLowerCase(java.util.Locale.ROOT), limit);
  }

  private static byte[] bounded(InputStream input, int limit) throws IOException {
    var result = new ByteArrayOutputStream();
    var buffer = new byte[Math.min(4096, limit)];
    while (true) {
      int count = input.read(buffer, 0, (int) Math.min(buffer.length, 1L + limit - result.size()));
      if (count < 0) return result.toByteArray();
      if ((long) result.size() + count > limit) return null;
      result.write(buffer, 0, count);
    }
  }

  /**
   * Checks for another item, waiting for the response as needed.
   *
   * @return true when another item is available
   * @throws ServiceError if the service sends a terminal error
   * @throws StreamProtocolError for malformed frames, invalid items or a missing terminal event
   * @throws NetworkError if the transport fails or the deadline expires
   * @throws CancellationException if the caller closes the stream before completion
   * @throws IllegalStateException if another read is in progress
   */
  @Override public boolean hasNext() {
    enter();
    try { return fill(); } finally { reading.set(false); }
  }

  /**
   * Advances the iterator to the next item.
   *
   * @return the next typed item
   * @throws NoSuchElementException after normal completion
   * @throws ServiceError if the service sends a terminal error
   * @throws StreamProtocolError for malformed frames, invalid items or a missing terminal event
   * @throws NetworkError if the transport fails or the deadline expires
   * @throws CancellationException if the caller closes the stream before completion
   * @throws IllegalStateException if another read is in progress
   */
  @Override public T next() {
    enter();
    try {
      fill();
      synchronized (this) {
        if (failure != null) throw failure;
        if (next == null) throw new NoSuchElementException();
        T value = next;
        next = null;
        return value;
      }
    } finally { reading.set(false); }
  }

  private void enter() {
    if (!reading.compareAndSet(false, true))
      throw new IllegalStateException("concurrent response stream reads are unsupported");
  }

  private boolean fill() {
    if (expires - System.nanoTime() <= 0) expire();
    synchronized (this) {
      if (failure != null) throw failure;
      if (finished || next != null) return next != null;
    }
    try {
      T item = readItem();
      if (expires - System.nanoTime() <= 0) expire();
      if (item == null) finish(terminalError);
      synchronized (this) { if (!finished) next = item; }
    } catch (IOException error) {
      finish(new NetworkError(error));
    } catch (RuntimeException error) {
      finish(error);
    }
    synchronized (this) {
      if (failure != null) throw failure;
      return next != null;
    }
  }

  private T readItem() throws IOException {
    while (true) {
      int b = input.read();
      if (b < 0) {
        if (!terminal) throw protocol("EOF without terminal");
        return null;
      }
      if (skipLf) {
        skipLf = false;
        if (b == '\n') {
          if (crBytes == limit) throw protocol("frame exceeds byte limit");
          if (frameBytes != 0) frameBytes++;
          continue;
        }
      }
      if (terminal) throw protocol("bytes after terminal");
      if (frameBytes == limit) throw protocol("frame exceeds byte limit");
      frameBytes++;
      if (b != '\r' && b != '\n') { line.write(b); continue; }
      skipLf = b == '\r';
      crBytes = frameBytes;
      String text = decodeLine();
      if (text.isEmpty()) {
        if (skipLf && crBytes == limit && data.length() != 0) {
          // At the exact limit, account for CRLF before exposing the event.
          input.mark(1);
          if (input.read() == '\n') throw protocol("frame exceeds byte limit");
          input.reset();
          skipLf = false;
        }
        String type = event;
        event = "";
        frameBytes = 0;
        if (data.length() == 0) {
          if (!type.isEmpty() && !type.equals("message")) throw protocol("control without data");
          continue;
        }
        String json = data.substring(0, data.length() - 1);
        data.setLength(0);
        JsonElement value = parse(json);
        switch (type) {
          case "", "message":
            try {
              if (!value.isJsonObject()) throw protocol("invalid item");
              return java.util.Objects.requireNonNull(decode.apply(value));
            } catch (RuntimeException invalid) { throw protocol("invalid item"); }
          case "crucible.complete":
            if (!value.isJsonObject() || !value.getAsJsonObject().isEmpty()) throw protocol("invalid completion");
            terminal = true;
            break;
          case "crucible.error":
            terminalError = decodeTerminal(value, json);
            terminal = true;
            break;
          default: throw protocol("unknown event");
        }
      } else {
        int colon = text.indexOf(':');
        String field = colon < 0 ? text : text.substring(0, colon);
        String value = colon < 0 ? "" : text.substring(colon + 1);
        if (value.startsWith(" ")) value = value.substring(1);
        if (field.equals("event")) event = value;
        if (field.equals("data")) data.append(value).append('\n');
      }
    }
  }

  private String decodeLine() {
    String text;
    try { text = StandardCharsets.UTF_8.newDecoder().decode(ByteBuffer.wrap(line.toByteArray())).toString(); }
    catch (CharacterCodingException invalid) { throw protocol("invalid UTF-8"); }
    line.reset();
    if (!first) return text;
    first = false;
    return text.startsWith("\ufeff") ? text.substring(1) : text;
  }

  private ServiceError decodeTerminal(JsonElement value, String data) {
    try {
      var object = value.getAsJsonObject();
      var type = object.getAsJsonPrimitive("type");
      var code = object.getAsJsonPrimitive("status");
      if (!type.isString() || type.getAsString().isEmpty() || !code.isNumber()
          || !code.getAsString().matches("[45][0-9]{2}"))
        throw protocol("invalid error envelope");
      return decodeError.decode(type.getAsString(), code.getAsInt(),
          java.util.Objects.requireNonNull(object.getAsJsonObject("error")),
          data.getBytes(StandardCharsets.UTF_8));
    } catch (RuntimeException invalid) { throw protocol("invalid error envelope"); }
  }

  private static JsonElement parse(String data) {
    try (var reader = new JsonReader(new StringReader(data))) {
      reader.setStrictness(Strictness.STRICT);
      var value = readValue(reader, 0);
      if (reader.peek() != com.google.gson.stream.JsonToken.END_DOCUMENT) throw protocol("trailing JSON");
      return value;
    } catch (IOException | RuntimeException invalid) { throw protocol("malformed JSON"); }
  }

  private static JsonElement readValue(JsonReader reader, int depth) throws IOException {
    if (depth > 255) throw protocol("JSON nesting exceeds limit");
    return switch (reader.peek()) {
      case BEGIN_OBJECT -> {
        var object = new JsonObject();
        reader.beginObject();
        while (reader.hasNext()) {
          String key = reader.nextName();
          if (object.has(key)) throw protocol("duplicate JSON key");
          object.add(key, readValue(reader, depth + 1));
        }
        reader.endObject();
        yield object;
      }
      case BEGIN_ARRAY -> {
        var array = new JsonArray();
        reader.beginArray();
        while (reader.hasNext()) array.add(readValue(reader, depth + 1));
        reader.endArray();
        yield array;
      }
      case STRING -> new JsonPrimitive(reader.nextString());
      case NUMBER -> JsonParser.parseString(reader.nextString());
      case BOOLEAN -> new JsonPrimitive(reader.nextBoolean());
      case NULL -> { reader.nextNull(); yield JsonNull.INSTANCE; }
      default -> throw protocol("expected JSON value");
    };
  }

  private static StreamProtocolError protocol(String reason) { return new StreamProtocolError(reason); }
}
