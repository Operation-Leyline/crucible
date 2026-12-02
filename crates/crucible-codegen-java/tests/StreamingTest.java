package qualification;

import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import example.streams.ClientConfig;
import example.streams.NetworkError;
import example.streams.ResponseStream;
import example.streams.StreamProtocolError;
import example.streams.StreamsClient;
import example.streams.StreamsException;
import example.streams.model.HeaderFailure;
import example.streams.model.Progress;
import example.streams.model.WorkFailed;
import java.lang.reflect.InvocationTargetException;
import java.net.http.HttpClient;
import java.net.http.HttpTimeoutException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.time.Duration;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.CancellationException;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.TimeoutException;

public final class StreamingTest {
  private static final HttpClient HTTP = HttpClient.newHttpClient();

  private static void check(boolean valid, String message) {
    if (!valid) throw new AssertionError(message);
  }

  private static <T extends Throwable> T expect(Class<T> type, Runnable action) {
    try { action.run(); }
    catch (RuntimeException error) {
      if (type.isInstance(error)) return type.cast(error);
      throw error;
    }
    throw new AssertionError("expected " + type.getSimpleName());
  }

  private static StreamsClient client(String endpoint, String name, int limit, Duration timeout) {
    var config = new ClientConfig();
    config.endpoint = endpoint;
    config.httpClient = HTTP;
    config.token = () -> "token";
    config.maxAttempts = List.of("bad-profile", "late", "retry-opening", "unsafe-opening").contains(name) ? 2 : 1;
    config.maxStreamEventBytes = limit;
    config.timeout = timeout;
    config.middleware.add(request -> request.headers.put("x-case", name));
    return new StreamsClient(config);
  }

  private static StreamsClient client(String endpoint, String name) {
    return client(endpoint, name, 1024 * 1024, Duration.ofSeconds(6));
  }

  public static void main(String[] args) throws Exception {
    String endpoint = args[0];
    var cases = JsonParser.parseString(Files.readString(Path.of(args[1]))).getAsJsonObject().getAsJsonArray("cases");
    for (var vector : cases) {
      JsonObject test = vector.getAsJsonObject();
      String name = test.get("name").getAsString();
      int limit = test.has("limit") ? test.get("limit").getAsInt() : 1024 * 1024;
      try (var stream = client(endpoint, name, limit, Duration.ofSeconds(6)).watch()) {
        check(stream.metadata().status() == 200, name + " opening metadata");
        var items = new ArrayList<Progress>();
        Runnable consume = () -> stream.forEachRemaining(items::add);
        if (test.get("valid").getAsBoolean()) consume.run();
        else expect(StreamProtocolError.class, consume);
        check(items.size() == test.get("items").getAsInt(), name + " item count");
        if (name.equals("multiline-cr")) check(items.get(0).ready().equals("café"), name);
        if (name.equals("unknown-union")) check(items.get(0).unknownVariant.name().equals("future"), name);
      }
    }
    try (ResponseStream<Progress> stream = client(endpoint, "multi").publishAsync(b -> b.topic("consumer")).get(3, TimeUnit.SECONDS)) {
      var values = new ArrayList<String>();
      while (stream.hasNext()) {
        check(stream.hasNext(), "hasNext is idempotent");
        values.add(stream.next().ready());
      }
      check(values.equals(List.of("first", "second")), "typed POST stream");
    }
    for (String name : List.of("opening", "gzip", "gzip-concat", "gzip-stored", "gzip-dynamic", "deflate")) {
      var error = expect(WorkFailed.class, client(endpoint, name)::watch);
      check(error.status() == 503 && error.requestId().equals("fixture") && error.message().equals("opening")
          && error.reason().value().equals("broken") && error.docUrl().endsWith("/WorkFailed/reason-broken"),
          name + " modeled opening error");
    }
    for (String name : List.of("gzip-expanded-limit", "gzip-wire-limit", "gzip-truncated", "gzip-truncated-member", "gzip-corrupt")) {
      var error = expect(StreamsException.class, client(endpoint, name, 256, Duration.ofSeconds(6))::watch);
      check(error.getClass() == StreamsException.class && error.status() == 503
          && error.errorName().equals("WorkFailed") && error.requestId().equals("fixture")
          && error.docUrl().endsWith("/WorkFailed"), name + " fallback");
    }
    var deepError = expect(StreamsException.class, client(endpoint, "opening-depth")::watch);
    check(deepError.getClass() == StreamsException.class && deepError.status() == 503
        && deepError.requestId().equals("fixture"), "deep opening error retains HTTP metadata");
    expect(WorkFailed.class, () -> client(endpoint, "unsafe-opening").publish(b -> b.topic("consumer")));
    check(expect(StreamsException.class, client(endpoint, "opening-unknown")::watch)
        .errorName().equals("FutureError"), "opening header is authoritative");
    expect(StreamProtocolError.class, client(endpoint, "bad-profile")::watch);
    for (String name : List.of("duplicate-key", "depth")) {
      try (var stream = client(endpoint, name).watch()) {
        expect(StreamProtocolError.class, stream::hasNext);
      }
    }
    try (var stream = client(endpoint, "retry-opening").watch()) {
      check(stream.next().ready().equals("first") && !stream.hasNext(), "opening retry");
    }
    try (var stream = client(endpoint, "crlf-over-limit", 256, Duration.ofSeconds(6)).watch()) {
      expect(StreamProtocolError.class, stream::next);
    }
    for (String name : List.of("bare-cr-at-limit", "crlf-at-limit")) {
      try (var stream = client(endpoint, name, 256, Duration.ofSeconds(6)).watch()) {
        check(!stream.next().ready().isEmpty() && !stream.hasNext(), name);
      }
    }
    try (var stream = client(endpoint, "late").watch()) {
      check(stream.next().ready().equals("first"), "item precedes late error");
      var error = expect(HeaderFailure.class, stream::hasNext);
      check(error.status() == 409 && error.reason().value().equals("broken") && error.message().equals("late"),
          "terminal fields use document values");
      check(expect(HeaderFailure.class, stream::hasNext) == error, "stable terminal failure");
    }
    try (var stream = client(endpoint, "late-malformed").watch()) {
      check(stream.next().ready().equals("first"), "item precedes malformed late error");
      expect(StreamProtocolError.class, stream::hasNext);
    }
    var early = client(endpoint, "early-close").watch();
    early.close();
    expect(CancellationException.class, early::hasNext);
    var blocked = client(endpoint, "blocked-close").watch();
    check(blocked.next().ready().equals("first"), "item arrives before the connection closes");
    var reading = new CountDownLatch(1);
    var reader = CompletableFuture.runAsync(() -> {
      reading.countDown();
      expect(CancellationException.class, blocked::hasNext);
    });
    check(reading.await(3, TimeUnit.SECONDS), "reader started");
    try {
      reader.get(100, TimeUnit.MILLISECONDS);
      throw new AssertionError("read did not wait for the response");
    } catch (TimeoutException expected) {
      // The next read is waiting for the still-open response.
    }
    blocked.close();
    reader.get(3, TimeUnit.SECONDS);
    try (var stream = client(endpoint, "deadline", 1024 * 1024, Duration.ofSeconds(1)).watch()) {
      Thread.sleep(1300);
      var error = expect(NetworkError.class, stream::hasNext);
      check(error.getCause() instanceof HttpTimeoutException, "deadline takes precedence over waiting item");
    }
    var opening = client(endpoint, "opening-cancel").watchAsync();
    Path openingStarted = Path.of(args[2]);
    long signalDeadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(3);
    while (!Files.exists(openingStarted) && System.nanoTime() < signalDeadline) Thread.sleep(10);
    check(Files.exists(openingStarted), "fixture received the opening request");
    check(opening.cancel(true), "opening cancels");
    interruptedOpenClosesStream(endpoint);

    var credentials = new CountDownLatch(1);
    var config = new ClientConfig();
    config.endpoint = endpoint;
    config.httpClient = HTTP;
    config.timeout = Duration.ofMillis(250);
    config.token = () -> {
      try { credentials.await(); }
      catch (InterruptedException error) { Thread.currentThread().interrupt(); }
      return "token";
    };
    var beforeSend = new StreamsClient(config).watchAsync();
    try {
      beforeSend.get(3, TimeUnit.SECONDS);
      throw new AssertionError("deadline during credentials should fail the open");
    } catch (ExecutionException error) {
      check(error.getCause() instanceof NetworkError network && network.getCause() instanceof HttpTimeoutException,
          "deadline before headers uses the same network timeout as iteration");
    } finally {
      credentials.countDown();
    }
    System.out.println("Java response streaming qualification passed");
  }

  private static void interruptedOpenClosesStream(String endpoint) throws Exception {
    try (var stream = client(endpoint, "opening-interrupted-race").watch()) {
      // Simulate get observing the interruption just before success won the race.
      var future = new CompletableFuture<ResponseStream<Progress>>() {
        @Override public ResponseStream<Progress> get() throws InterruptedException {
          throw new InterruptedException();
        }
      };
      future.complete(stream);
      var await = Class.forName("example.streams.ClientRuntime").getDeclaredMethod("awaitStream", CompletableFuture.class);
      await.setAccessible(true);
      try {
        await.invoke(null, future);
        throw new AssertionError("interrupted opening must throw");
      } catch (InvocationTargetException error) {
        check(error.getCause() instanceof CancellationException, "interrupted opening cancelled");
        check(Thread.interrupted(), "interruption flag restored");
      }
      expect(CancellationException.class, stream::hasNext);
    }
  }
}
