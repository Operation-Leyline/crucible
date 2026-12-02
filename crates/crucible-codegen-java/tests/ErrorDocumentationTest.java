package example.error_docs;

import com.sun.net.httpserver.HttpServer;
import example.error_docs.model.HeaderError;
import example.error_docs.model.Reason;
import java.net.InetSocketAddress;
import java.nio.charset.StandardCharsets;
import java.util.List;
import java.util.Objects;
import java.util.concurrent.CompletionException;
import java.util.concurrent.atomic.AtomicReference;

/** A separate consumer of the packaged SDK, over native JDK HTTP. */
public final class ErrorDocumentationTest {
  private record Case(int status, String identity, String body, String header, String page, boolean typed,
                      String expectedName) {
    Case(int status, String identity, String body, String header, String page, boolean typed) {
      this(status, identity, body, header, page, typed, null);
    }
  }
  private static final String BASE = "https://docs.example.test/errors/";
  private static Case denied(String reason, String suffix) {
    return new Case(403, "Denied", "{\"message\":\"denied\",\"detail\":" + reason + "}", null,
        "Denied" + suffix, true);
  }

  private static Case identityCase(int status, String header, String bodyType, String expectedName) {
    var body = "{\"__type\":" + bodyType + ",\"message\":\"denied\",\"detail\":\"access/needed\"}";
    boolean typed = "Denied".equals(expectedName);
    return new Case(status, header, body, null, typed ? "Denied/reason-access%2Fneeded" : null, typed, expectedName);
  }
  public static void main(String[] args) throws Exception {
    var cases = List.of(
        new Case(200, null, "{\"detail\":\"from body\",\"reason\":\"..\"}", null, null, false),
        new Case(200, null, "{\"detail\":\"from body\",\"reason\":null}", null, null, false),
        new Case(200, null, "{\"detail\":\"from body\",\"reason\":\"..\"}", "access/needed", null, false),
        new Case(419, "DefaultReason", "{\"message\":\"denied\"}", null, "DefaultReason/reason-access%2Fneeded", true),
        new Case(420, "DefaultEmptyReason", "{\"message\":\"denied\"}", null, "DefaultEmptyReason/reason-", true),
        new Case(419, "DefaultReason", "{\"message\":\"denied\",\"detail\":null}", null, "DefaultReason", false),
        new Case(419, "DefaultReason", "{\"message\":\"denied\",\"detail\":\"future\"}", null, "DefaultReason", true),
        new Case(419, "DefaultReason", "{invalid", null, "DefaultReason", false),
        new Case(419, "DefaultReason", "42", null, "DefaultReason", false),
        new Case(419, "DefaultReason", "[]", null, "DefaultReason", false),
        new Case(419, "DefaultReason", "null", null, "DefaultReason", false),
        new Case(419, "DefaultReason", "{}", null, "DefaultReason/reason-access%2Fneeded", true),
        new Case(420, "DefaultEmptyReason", "{invalid", null, "DefaultEmptyReason", false),
        new Case(420, "DefaultEmptyReason", "42", null, "DefaultEmptyReason", false),
        new Case(420, "DefaultEmptyReason", "[]", null, "DefaultEmptyReason", false),
        new Case(420, "DefaultEmptyReason", "null", null, "DefaultEmptyReason", false),
        new Case(420, "DefaultEmptyReason", "{}", null, "DefaultEmptyReason/reason-", true),
        new Case(419, "DefaultReason", "", null, "DefaultReason/reason-access%2Fneeded", true),
        new Case(420, "DefaultEmptyReason", "", null, "DefaultEmptyReason/reason-", true),
        new Case(421, "BlobPayloadError", "not-json /blob", "access/needed", "BlobPayloadError/reason-access%2Fneeded", true),
        new Case(421, "BlobPayloadError", "", "", "BlobPayloadError/reason-", true),
        new Case(419, "DefaultReason", " \t\r\n ", null, "DefaultReason/reason-access%2Fneeded", true),
        new Case(419, "DefaultReason", "\u000b", null, "DefaultReason", false),
        new Case(419, "DefaultReason", "\u00a0", null, "DefaultReason", false),
        new Case(420, "DefaultEmptyReason", " \t\r\n ", null, "DefaultEmptyReason/reason-", true),
        new Case(420, "DefaultEmptyReason", "\u000b", null, "DefaultEmptyReason", false),
        new Case(420, "DefaultEmptyReason", "\u00a0", null, "DefaultEmptyReason", false),
        new Case(403, "Denied", "{\"message\":\"denied\",\"detail\":\"access/needed\",\"extra\":NaN}", null, "Denied", false),
        new Case(403, "Denied", "{\"message\":\"denied\",\"detail\":\"access/needed\",\"extra\":Infinity}", null, "Denied", false),
        new Case(403, "Denied", "{\"message\":\"denied\",\"detail\":\"access/needed\",\"extra\":-Infinity}", null, "Denied", false),
        new Case(423, "DocumentPayloadError", "{\"value\":1.25}", "access/needed", "DocumentPayloadError/reason-access%2Fneeded", true),
        new Case(423, "DocumentPayloadError", "[1,true,null]", "access/needed", "DocumentPayloadError/reason-access%2Fneeded", true),
        new Case(423, "DocumentPayloadError", "42", "access/needed", "DocumentPayloadError/reason-access%2Fneeded", true),
        new Case(423, "DocumentPayloadError", "null", "access/needed", "DocumentPayloadError/reason-access%2Fneeded", true),
        new Case(423, "DocumentPayloadError", "\"NaN\"", "access/needed", "DocumentPayloadError/reason-access%2Fneeded", true),
        new Case(423, "DocumentPayloadError", "", "access/needed", "DocumentPayloadError/reason-access%2Fneeded", true),
        new Case(423, "DocumentPayloadError", " \t\r\n", "access/needed", "DocumentPayloadError/reason-access%2Fneeded", true),
        new Case(423, "DocumentPayloadError", "NaN", "access/needed", "DocumentPayloadError", false),
        new Case(423, "DocumentPayloadError", "{\"value\":NaN}", "access/needed", "DocumentPayloadError", false),
        new Case(423, "DocumentPayloadError", "Infinity", "access/needed", "DocumentPayloadError", false),
        new Case(423, "DocumentPayloadError", "\u000b", "access/needed", "DocumentPayloadError", false),
        new Case(423, "DocumentPayloadError", "\u00a0", "access/needed", "DocumentPayloadError", false),
        new Case(423, "DocumentPayloadError", "\f", "access/needed", "DocumentPayloadError", false),
        denied("\"access/needed\"", "/reason-access%2Fneeded"),
        denied("\"\"", "/reason-"), denied("\"..\"", "/reason-%2E%2E"),
        denied("\"caf\u00e9\"", "/reason-caf%C3%A9"), denied("null", ""),
        denied("\"future\"", ""), denied("\"secret\"", ""),
        new Case(403, "Denied", "{\"message\":\"denied\"}", null, "Denied", true),
        new Case(418, "MappedReasonError", "{\"message\":\"denied\",\"failureReason\":\"access/needed\"}", null,
            "MappedReasonError/reason-access%2Fneeded", true),
        new Case(409, "HeaderError", "{\"message\":\"denied\",\"reason\":\"future\"}", "access/needed",
            "HeaderError/reason-access%2Fneeded", true),
        new Case(409, "HeaderError", "{\"message\":\"denied\"}", null, "HeaderError", true),
        new Case(409, "HeaderError", "{\"message\":\"denied\",\"reason\":\"..\"}", null, "HeaderError", true),
        new Case(409, "HeaderError", "{\"message\":\"denied\",\"reason\":null}", null, "HeaderError", true),
        new Case(409, "HeaderError", "{\"message\":\"denied\"}", "", "HeaderError/reason-", true),
        new Case(422, "PayloadError", "access/needed", null, "PayloadError/reason-access%2Fneeded", true),
        new Case(422, "PayloadError", "", null, "PayloadError/reason-", true),
        new Case(422, "PayloadError", "future", null, "PayloadError", true),
        new Case(400, "PlainError", "{\"message\":\"denied\",\"reason\":\"access/needed\"}", null, "PlainError", true),
        new Case(402, "RequiredReason", "{\"reason\":\"access/needed\"}", null,
            "RequiredReason/reason-access%2Fneeded", true),
        new Case(402, "RequiredReason", "{}", null, "RequiredReason", false),
        new Case(402, "RequiredReason", "{\"reason\":null}", null, "RequiredReason", false),
        new Case(403, "Denied", "{\"detail\":\"access/needed\"}", null, "Denied", false),
        new Case(403, "Denied", "{\"message\":\"denied\",\"detail\":{}}", null, "Denied", false),
        new Case(403, "UnknownFuture", "{\"message\":\"denied\",\"detail\":\"access/needed\"}", null, null, false),
        identityCase(403, "UnknownFuture", "\"Denied\"", "UnknownFuture"),
        identityCase(400, "Denied", "\"PlainError\"", "Denied"),
        identityCase(403, "UnknownFuture", "null", "UnknownFuture"),
        identityCase(409, null, "\"Denied\"", "Denied"),
        identityCase(403, "UnknownFuture", "\"OtherFuture\"", "UnknownFuture"),
        identityCase(403, null, "\"OtherFuture\"", "OtherFuture"),
        identityCase(403, "", "\"Denied\"", ""),
        new Case(403, null, "{\"message\":\"denied\",\"detail\":\"access/needed\"}", null,
            "Denied/reason-access%2Fneeded", true),
        new Case(599, null, "{}", null, null, false),
        new Case(403, "Denied", "{\"message\":\"denied\",\"docUrl\":\"https://evil.test/\"}", null, "Denied", true));
    var selected = new AtomicReference<Case>();
    var failure = new AtomicReference<Throwable>();
    var server = HttpServer.create(new InetSocketAddress("127.0.0.1", 0), 0);
    server.createContext("/inspect", exchange -> {
      try {
        if (!exchange.getRequestMethod().equals("GET")) throw new AssertionError("GET request");
        if (!"1".equals(exchange.getRequestHeaders().getFirst("Example-Version")) || exchange.getRequestHeaders().getFirst("Crucible-Version") != null) throw new AssertionError("release carrier");
        var test = selected.get();
        if (test.identity != null) exchange.getResponseHeaders().add("x-crucible-error", test.identity);
        if (test.header != null) exchange.getResponseHeaders().add("X-Error-Reason", test.header);
        exchange.getResponseHeaders().add("x-request-id", "documentation-consumer");
        var bytes = test.body.getBytes(StandardCharsets.UTF_8);
        exchange.sendResponseHeaders(test.status, bytes.length);
        exchange.getResponseBody().write(bytes);
      } catch (Throwable error) { failure.set(error); }
      finally { exchange.close(); }
    });
    server.start();
    try {
      var config = new ClientConfig();
      config.endpoint = "http://127.0.0.1:" + server.getAddress().getPort();
      config.maxAttempts = 1;
      var client = new TroubleshootingClient(config);
      for (var test : cases) for (boolean async : List.of(false, true)) {
        selected.set(test);
        if (test.status == 200) {
          var output = async ? client.inspectAsync().join() : client.inspect();
          if (!"from body".equals(output.detail())) throw new AssertionError("missing output detail");
          checkReason(test, output.reason);
          continue;
        }
        ServiceError actual;
        try {
          if (async) client.inspectAsync().join(); else client.inspect();
          throw new AssertionError("expected service error");
        } catch (CompletionException error) {
          if (!(error.getCause() instanceof ServiceError)) throw error;
          actual = (ServiceError) error.getCause();
        } catch (ServiceError error) { actual = error; }
        var expected = test.page == null ? null : BASE + test.page;
        if (!Objects.equals(actual.docUrl(), expected))
          throw new AssertionError(test + " async=" + async + " URL=" + actual.docUrl());
        boolean typed = !actual.getClass().equals(TroubleshootingException.class);
        if (typed != test.typed || actual.status() != test.status
            || !"documentation-consumer".equals(actual.requestId()))
          throw new AssertionError(test + " type/metadata=" + actual.getClass());
        if ("HeaderError".equals(test.identity)) checkReason(test, ((HeaderError) actual).reason);
        if (test.expectedName != null && (!test.expectedName.equals(actual.errorName())
            || !java.util.Objects.equals(test.identity, actual.headers().firstValue("x-crucible-error").orElse(null))
            || !test.body.equals(new String(actual.body(), StandardCharsets.UTF_8))))
          throw new AssertionError(test + " async=" + async + " identity/metadata=" + actual.errorName());
      }
      if (failure.get() != null) throw new AssertionError(failure.get());
    } finally { server.stop(0); }
    System.out.println("Java error documentation: " + cases.size() * 2 + " real HTTP cases passed");
  }

  private static void checkReason(Case test, OptionalValue<Reason> reason) {
    if (reason.present() != (test.header != null)
        || !Objects.equals(reason.value(), test.header == null ? null : new Reason(test.header)))
      throw new AssertionError(test + " bound reason=" + reason);
  }
}
