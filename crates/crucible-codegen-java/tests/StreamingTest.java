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
import java.util.AbstractList;
import java.util.ArrayList;
import java.util.List;
import java.util.NoSuchElementException;
import java.util.concurrent.CancellationException;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicReference;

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
    config.maxAttempts = List.of("bad-profile", "late", "retry-opening", "retry-opening-io",
        "retry-after-overflow", "unsafe-opening", "transport-failure").contains(name) ? 2 : 1;
    config.maxStreamEventBytes = limit;
    config.timeout = timeout;
    config.middleware.add(request -> request.headers.put("x-case", name));
    if (name.equals("stream-defaults")) {
      config.headers.put("Accept", "application/json");
      config.headers.put("Accept-Encoding", "gzip");
      config.middleware.add(request -> request.headers.put("x-stream-signature",
          request.headers.get("accept") + "|" + request.headers.get("accept-encoding")));
    }
    return new StreamsClient(config);
  }

  private static StreamsClient client(String endpoint, String name) {
    return client(endpoint, name, 1024 * 1024, Duration.ofSeconds(6));
  }

  private static void waitFor(Path signals, String signal) throws InterruptedException {
    waitFor(signals, signal, 4);
  }

  private static void waitFor(Path signals, String signal, int seconds) throws InterruptedException {
    long end = System.nanoTime() + TimeUnit.SECONDS.toNanos(seconds);
    Path path = signals.resolve(signal);
    while (!Files.exists(path) && System.nanoTime() < end) Thread.sleep(10);
    check(Files.exists(path), "fixture did not signal " + signal);
  }

  public static void main(String[] args) throws Exception {
    String endpoint = args[0];
    Path signals = Path.of(args[2]);
    var invalidConfig = new ClientConfig();
    invalidConfig.endpoint = endpoint;
    invalidConfig.maxStreamEventBytes = 255;
    expect(IllegalArgumentException.class, () -> new StreamsClient(invalidConfig));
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
        if (name.equals("zero")) expect(NoSuchElementException.class, stream::next);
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
    check(expect(WorkFailed.class, client(endpoint, "options-gzip")::optionsWatch).reason().value().equals("broken"),
        "compressed OPTIONS opening error");
    for (String name : List.of("gzip-expanded-limit", "gzip-wire-limit", "gzip-truncated",
        "gzip-truncated-member", "gzip-corrupt", "deflate-corrupt")) {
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
    expect(StreamProtocolError.class, client(endpoint, "encoded-success")::watch);
    expect(StreamProtocolError.class, client(endpoint, "unterminated-profile")::watch);
    expect(StreamProtocolError.class, client(endpoint, "invalid-quoted-profile")::watch);
    for (String name : List.of("stream-defaults", "quoted-profile", "escaped-profile")) {
      try (var stream = client(endpoint, name).watch()) {
        check(stream.next().ready().equals("first") && !stream.hasNext(), name);
      }
    }
    try (var stream = client(endpoint, "bound-headers")
        .boundHeaders(b -> b.accepted("text/event-stream; q=1").encoding("identity;q=1"))) {
      check(stream.next().ready().equals("first") && !stream.hasNext(), "modeled stream request headers");
    }
    for (String name : List.of("duplicate-key", "depth", "control-without-data")) {
      try (var stream = client(endpoint, name).watch()) {
        expect(StreamProtocolError.class, stream::hasNext);
      }
    }
    for (String name : List.of("retry-opening", "retry-opening-io", "retry-after-overflow")) {
      try (var stream = client(endpoint, name).watch()) {
        check(stream.next().ready().equals("first") && !stream.hasNext(), name);
      }
    }
    for (String name : List.of("crlf-over-limit", "heartbeat-crlf-over-limit")) {
      try (var stream = client(endpoint, name, 256, Duration.ofSeconds(6)).watch()) {
        expect(StreamProtocolError.class, stream::next);
      }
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
    try (var stream = client(endpoint, "transport-failure").watch()) {
      check(stream.next().ready().equals("first"), "item precedes transport failure");
      Files.createFile(signals.resolve("transport-failure-item"));
      expect(NetworkError.class, stream::hasNext);
    }
    var early = client(endpoint, "early-close").watch();
    early.close();
    expect(CancellationException.class, early::hasNext);
    var blocked = client(endpoint, "blocked-close").watch();
    check(blocked.next().ready().equals("first"), "item arrives before the connection closes");
    var reading = new CountDownLatch(1);
    var readThread = new AtomicReference<Thread>();
    var reader = CompletableFuture.runAsync(() -> {
      readThread.set(Thread.currentThread());
      reading.countDown();
      expect(CancellationException.class, blocked::hasNext);
    });
    check(reading.await(3, TimeUnit.SECONDS), "reader started");
    long readEnd = System.nanoTime() + TimeUnit.SECONDS.toNanos(3);
    while (java.util.Arrays.stream(readThread.get().getStackTrace()).noneMatch(frame ->
        frame.getClassName().equals(ResponseStream.class.getName()) && frame.getMethodName().equals("readItem"))) {
      check(System.nanoTime() < readEnd, "first reader entered the held response");
      Thread.sleep(10);
    }
    expect(IllegalStateException.class, blocked::next);
    blocked.close();
    reader.get(3, TimeUnit.SECONDS);
    try (var stream = client(endpoint, "deadline", 1024 * 1024, Duration.ofSeconds(5)).watch()) {
      waitFor(signals, "deadline-closed", 8);
      var error = expect(NetworkError.class, stream::hasNext);
      check(error.getCause() instanceof HttpTimeoutException, "deadline takes precedence over waiting item");
    }
    var opening = client(endpoint, "opening-cancel").watchAsync();
    waitFor(signals, "opening-cancel-started");
    check(opening.cancel(true), "opening cancels");
    interruptedOpenClosesStream(endpoint);
    openingCallbackCleanup(endpoint, signals, "opening-error-cancel", true);
    openingCallbackCleanup(endpoint, signals, "opening-error-timeout", false);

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
    preparationDeadline(endpoint);
    encodingDeadline(endpoint);
    cancellingRetryInterruptsCredentials(endpoint);
    failedOpeningLeavesCallbackUninterrupted(endpoint);
    System.out.println("Java response streaming qualification passed");
  }

  private static void cancellingRetryInterruptsCredentials(String endpoint) throws Exception {
    var calls = new AtomicInteger();
    var retryStarted = new CountDownLatch(1);
    var release = new CountDownLatch(1);
    var interrupted = new CountDownLatch(1);
    var config = new ClientConfig();
    config.endpoint = endpoint;
    config.httpClient = HTTP;
    config.timeout = Duration.ofSeconds(30);
    config.baseDelay = Duration.ZERO;
    config.maxDelay = Duration.ZERO;
    config.maxAttempts = 2;
    config.middleware.add(request -> request.headers.put("x-case", "retry-blocked-token"));
    config.token = () -> {
      if (calls.incrementAndGet() > 1) {
        retryStarted.countDown();
        try { release.await(); }
        catch (InterruptedException error) { interrupted.countDown(); }
      }
      return "token";
    };
    try {
      var result = new StreamsClient(config).watchAsync();
      check(retryStarted.await(8, TimeUnit.SECONDS), "retry began resolving credentials");
      check(result.cancel(true) && result.isCancelled(), "opening retry cancels");
      check(interrupted.await(3, TimeUnit.SECONDS), "cancellation interrupted retry credentials");
    } finally {
      release.countDown();
    }
  }

  private static void openingCallbackCleanup(String endpoint, Path signals, String name, boolean cancel)
      throws Exception {
    var opening = client(endpoint, name, 1024 * 1024, Duration.ofSeconds(cancel ? 20 : 5)).watchAsync();
    var callback = new CountDownLatch(1);
    var unblock = new CountDownLatch(1);
    var outcome = new AtomicReference<Throwable>();
    CompletableFuture<?> downstream;
    CompletableFuture<Boolean> cancellation = null;
    try {
      var registration = CompletableFuture.supplyAsync(() -> opening.handle((stream, failure) -> {
        outcome.set(failure);
        callback.countDown();
        try { check(unblock.await(8, TimeUnit.SECONDS), "callback released"); }
        catch (InterruptedException error) { Thread.currentThread().interrupt(); }
        return null;
      }));
      downstream = registration.get(4, TimeUnit.SECONDS);
      waitFor(signals, name + "-started");
      if (cancel) cancellation = CompletableFuture.supplyAsync(() -> opening.cancel(true));
      check(callback.await(8, TimeUnit.SECONDS), "completion callback started");
      Throwable failure = outcome.get();
      if (cancel) check(failure instanceof CancellationException && opening.isCancelled(), "opening was cancelled");
      else check(failure instanceof NetworkError && failure.getCause() instanceof HttpTimeoutException,
          "opening exceeded its deadline");
      waitFor(signals, name + "-closed");
      check(!downstream.isDone(), "the callback was still blocked when HTTP closed");
    } finally {
      unblock.countDown();
    }
    downstream.get(4, TimeUnit.SECONDS);
    if (cancellation != null) check(cancellation.get(4, TimeUnit.SECONDS), "cancellation won");
  }

  private static void failedOpeningLeavesCallbackUninterrupted(String endpoint) throws Exception {
    var entered = new CountDownLatch(1);
    var fail = new CountDownLatch(1);
    var expected = new AssertionError("failed opening middleware");
    var config = new ClientConfig();
    config.endpoint = endpoint;
    config.timeout = Duration.ofSeconds(20);
    config.middleware.add(request -> {
      entered.countDown();
      try { fail.await(); }
      catch (InterruptedException error) { throw new AssertionError(error); }
      throw expected;
    });
    var opening = new StreamsClient(config).watchAsync();
    try {
      check(entered.await(4, TimeUnit.SECONDS), "opening middleware started");
      var callback = opening.handle((stream, failure) -> {
        check(failure == expected, "middleware error is preserved");
        check(!Thread.currentThread().isInterrupted(), "opening failure kept its callback uninterrupted");
        return null;
      });
      fail.countDown();
      callback.get(4, TimeUnit.SECONDS);
    } finally {
      fail.countDown();
    }
  }

  private static void preparationDeadline(String endpoint) throws Exception {
    var supplierStarted = new CountDownLatch(1);
    var unblock = new CountDownLatch(1);
    var config = new ClientConfig();
    config.endpoint = endpoint;
    config.httpClient = HTTP;
    config.timeout = Duration.ofSeconds(5);
    config.token = () -> "token";
    config.middleware.add(request -> request.headers.put("x-case", "blocked-token"));
    config.idempotencyToken = () -> {
      supplierStarted.countDown();
      try { unblock.await(8, TimeUnit.SECONDS); }
      catch (InterruptedException error) { Thread.currentThread().interrupt(); }
      return "late-token";
    };
    var client = new StreamsClient(config);
    try {
      var returned = CompletableFuture.supplyAsync(client::tokenPublishAsync);
      check(supplierStarted.await(4, TimeUnit.SECONDS), "idempotency token supplier started");
      var opening = returned.get(2, TimeUnit.SECONDS);
      try {
        opening.get(7, TimeUnit.SECONDS);
        throw new AssertionError("deadline during preparation should fail the open");
      } catch (ExecutionException error) {
        check(error.getCause() instanceof NetworkError network && network.getCause() instanceof HttpTimeoutException,
            "deadline includes idempotency token preparation");
      }
    } finally {
      unblock.countDown();
    }
  }

  private static void encodingDeadline(String endpoint) throws Exception {
    var entered = new CountDownLatch(1);
    var unblock = new CountDownLatch(1);
    var input = new AbstractList<String>() {
      @Override public int size() { return 1; }
      @Override public String get(int index) {
        entered.countDown();
        try { unblock.await(); }
        catch (InterruptedException error) { Thread.currentThread().interrupt(); }
        return "late";
      }
    };
    var config = new ClientConfig();
    config.endpoint = endpoint;
    config.timeout = Duration.ofSeconds(5);
    var client = new StreamsClient(config);
    try {
      var returned = CompletableFuture.supplyAsync(() -> client.encodePublishAsync(b -> b.items(input)));
      check(entered.await(4, TimeUnit.SECONDS), "input encoding started");
      var opening = returned.get(2, TimeUnit.SECONDS);
      try {
        opening.get(7, TimeUnit.SECONDS);
        throw new AssertionError("deadline during input encoding should fail the open");
      } catch (ExecutionException error) {
        check(error.getCause() instanceof NetworkError network && network.getCause() instanceof HttpTimeoutException,
            "deadline includes input encoding");
      }
    } finally {
      unblock.countDown();
    }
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
