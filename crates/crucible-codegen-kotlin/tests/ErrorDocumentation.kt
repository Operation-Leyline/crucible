package example.error_docs

import com.sun.net.httpserver.HttpServer
import example.error_docs.model.HeaderError
import example.error_docs.model.PlainError
import example.error_docs.model.RequestIdPayloadError
import java.net.InetSocketAddress
import java.util.concurrent.atomic.AtomicReference
import kotlinx.coroutines.async
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonPrimitive

private data class Case(val status: Int, val identity: String?, val body: String, val header: String?, val page: String?,
                        val typed: Boolean = true, val expectedName: String? = null,
                        val requestIdHeader: String? = "documentation-consumer", val expectedRequestId: String? = requestIdHeader)

private fun identityCase(status: Int, header: String?, bodyType: String, expectedName: String): Case {
    val body = """{"__type":$bodyType,"message":"denied","detail":"access/needed"}"""
    val typed = expectedName == "Denied"
    return Case(status, header, body, null, if (typed) "Denied/reason-access%2Fneeded" else null, typed, expectedName)
}

private suspend fun inspectFailure(client: TroubleshootingClient): ServiceError =
    try { client.inspect(); error("expected service error") } catch (error: ServiceError) { error }

fun main() = runBlocking {
    fun denied(reason: String, suffix: String) = Case(403, "Denied", "{\"message\":\"denied\",\"detail\":$reason}", null, "Denied$suffix")
    val cases = listOf(
        Case(200, null, "{\"detail\":\"from body\",\"reason\":\"..\"}", null, null),
        Case(200, null, "{\"detail\":\"from body\",\"reason\":null}", null, null),
        Case(200, null, "{\"detail\":\"from body\",\"reason\":\"..\"}", "access/needed", null),
        Case(419, "DefaultReason", "{\"message\":\"denied\"}", null, "DefaultReason/reason-access%2Fneeded", true),
        Case(420, "DefaultEmptyReason", "{\"message\":\"denied\"}", null, "DefaultEmptyReason/reason-", true),
        Case(419, "DefaultReason", "{\"message\":\"denied\",\"detail\":null}", null, "DefaultReason", false),
        Case(419, "DefaultReason", "{\"message\":\"denied\",\"detail\":\"future\"}", null, "DefaultReason", true),
        Case(419, "DefaultReason", "{invalid", null, "DefaultReason", false),
        Case(419, "DefaultReason", "42", null, "DefaultReason", false),
        Case(419, "DefaultReason", "[]", null, "DefaultReason", false),
        Case(419, "DefaultReason", "null", null, "DefaultReason", false),
        Case(419, "DefaultReason", "{}", null, "DefaultReason/reason-access%2Fneeded", true),
        Case(420, "DefaultEmptyReason", "{invalid", null, "DefaultEmptyReason", false),
        Case(420, "DefaultEmptyReason", "42", null, "DefaultEmptyReason", false),
        Case(420, "DefaultEmptyReason", "[]", null, "DefaultEmptyReason", false),
        Case(420, "DefaultEmptyReason", "null", null, "DefaultEmptyReason", false),
        Case(420, "DefaultEmptyReason", "{}", null, "DefaultEmptyReason/reason-", true),
        Case(419, "DefaultReason", "", null, "DefaultReason/reason-access%2Fneeded", true),
        Case(420, "DefaultEmptyReason", "", null, "DefaultEmptyReason/reason-", true),
        Case(421, "BlobPayloadError", "not-json /blob", "access/needed", "BlobPayloadError/reason-access%2Fneeded", true),
        Case(421, "BlobPayloadError", "", "", "BlobPayloadError/reason-", true),
        Case(419, "DefaultReason", " \t\r\n ", null, "DefaultReason/reason-access%2Fneeded", true),
        Case(419, "DefaultReason", "\u000b", null, "DefaultReason", false),
        Case(419, "DefaultReason", "\u00a0", null, "DefaultReason", false),
        Case(420, "DefaultEmptyReason", " \t\r\n ", null, "DefaultEmptyReason/reason-", true),
        Case(420, "DefaultEmptyReason", "\u000b", null, "DefaultEmptyReason", false),
        Case(420, "DefaultEmptyReason", "\u00a0", null, "DefaultEmptyReason", false),
        Case(403, "Denied", "{\"message\":\"denied\",\"detail\":\"access/needed\",\"extra\":NaN}", null, "Denied", false),
        Case(403, "Denied", "{\"message\":\"denied\",\"detail\":\"access/needed\",\"extra\":Infinity}", null, "Denied", false),
        Case(403, "Denied", "{\"message\":\"denied\",\"detail\":\"access/needed\",\"extra\":-Infinity}", null, "Denied", false),
        Case(423, "DocumentPayloadError", "{\"value\":1.25}", "access/needed", "DocumentPayloadError/reason-access%2Fneeded", true),
        Case(423, "DocumentPayloadError", "[1,true,null]", "access/needed", "DocumentPayloadError/reason-access%2Fneeded", true),
        Case(423, "DocumentPayloadError", "42", "access/needed", "DocumentPayloadError/reason-access%2Fneeded", true),
        Case(423, "DocumentPayloadError", "null", "access/needed", "DocumentPayloadError/reason-access%2Fneeded", true),
        Case(423, "DocumentPayloadError", "\"NaN\"", "access/needed", "DocumentPayloadError/reason-access%2Fneeded", true),
        Case(423, "DocumentPayloadError", "", "access/needed", "DocumentPayloadError/reason-access%2Fneeded", true),
        Case(423, "DocumentPayloadError", " \t\r\n", "access/needed", "DocumentPayloadError/reason-access%2Fneeded", true),
        Case(423, "DocumentPayloadError", "NaN", "access/needed", "DocumentPayloadError", false),
        Case(423, "DocumentPayloadError", "{\"value\":NaN}", "access/needed", "DocumentPayloadError", false),
        Case(423, "DocumentPayloadError", "Infinity", "access/needed", "DocumentPayloadError", false),
        Case(423, "DocumentPayloadError", "\u000b", "access/needed", "DocumentPayloadError", false),
        Case(423, "DocumentPayloadError", "\u00a0", "access/needed", "DocumentPayloadError", false),
        Case(423, "DocumentPayloadError", "\u000c", "access/needed", "DocumentPayloadError", false),
        denied("\"access/needed\"", "/reason-access%2Fneeded"),
        denied("\"\"", "/reason-"), denied("\"..\"", "/reason-%2E%2E"),
        denied("\"caf\u00e9\"", "/reason-caf%C3%A9"), denied("null", ""),
        denied("\"future\"", ""), denied("\"secret\"", ""),
        Case(403, "Denied", "{\"message\":\"denied\"}", null, "Denied"),
        Case(418, "MappedReasonError", "{\"message\":\"denied\",\"failureReason\":\"access/needed\"}", null, "MappedReasonError/reason-access%2Fneeded"),
        Case(409, "HeaderError", "{\"message\":\"denied\",\"reason\":\"future\"}", "access/needed", "HeaderError/reason-access%2Fneeded"),
        Case(409, "HeaderError", "{\"message\":\"denied\"}", null, "HeaderError"),
        Case(409, "HeaderError", "{\"message\":\"denied\",\"reason\":\"..\"}", null, "HeaderError"),
        Case(409, "HeaderError", "{\"message\":\"denied\",\"reason\":null}", null, "HeaderError"),
        Case(409, "HeaderError", "{\"message\":\"denied\"}", "", "HeaderError/reason-"),
        Case(422, "PayloadError", "access/needed", null, "PayloadError/reason-access%2Fneeded"),
        Case(422, "PayloadError", "", null, "PayloadError/reason-"),
        Case(422, "PayloadError", "future", null, "PayloadError"),
        Case(400, "PlainError", "{\"message\":\"denied\",\"requestId\":\"body-request\",\"reason\":\"access/needed\"}", null, "PlainError",
            requestIdHeader = null, expectedRequestId = "body-request"),
        Case(409, "RequestIdPayloadError", "{\"requestId\":\"item-42\"}", null, "RequestIdPayloadError",
            requestIdHeader = null),
        Case(402, "RequiredReason", "{\"reason\":\"access/needed\"}", null, "RequiredReason/reason-access%2Fneeded"),
        Case(402, "RequiredReason", "{}", null, "RequiredReason", false),
        Case(402, "RequiredReason", "{\"reason\":null}", null, "RequiredReason", false),
        Case(403, "Denied", "{\"detail\":\"access/needed\"}", null, "Denied", false),
        Case(403, "Denied", "{\"message\":\"denied\",\"detail\":{}}", null, "Denied", false),
        Case(403, "UnknownFuture", "{\"message\":\"denied\",\"detail\":\"access/needed\"}", null, null, false),
        identityCase(403, "UnknownFuture", "\"Denied\"", "UnknownFuture"),
        identityCase(400, "Denied", "\"PlainError\"", "Denied"),
        identityCase(403, "UnknownFuture", "null", "UnknownFuture"),
        identityCase(409, null, "\"Denied\"", "Denied"),
        identityCase(403, "UnknownFuture", "\"OtherFuture\"", "UnknownFuture"),
        identityCase(403, null, "\"OtherFuture\"", "OtherFuture"),
        identityCase(403, "", "\"Denied\"", ""),
        Case(403, null, "{\"message\":\"denied\",\"detail\":\"access/needed\"}", null, "Denied/reason-access%2Fneeded"),
        Case(599, null, "{}", null, null, false),
        Case(403, "Denied", "{\"message\":\"denied\",\"docUrl\":\"https://evil.test/\"}", null, "Denied"),
    )
    val selected = AtomicReference<Case>()
    val failure = AtomicReference<Throwable>()
    val server = HttpServer.create(InetSocketAddress("127.0.0.1", 0), 0)
    server.createContext("/inspect") { exchange ->
        try {
            check(exchange.requestMethod == "GET")
            check(exchange.requestHeaders.getFirst("Example-Version") == "1")
            check(exchange.requestHeaders.getFirst("Crucible-Version") == null)
            val case = selected.get()
            case.identity?.let { exchange.responseHeaders.add("x-crucible-error", it) }
            case.header?.let { exchange.responseHeaders.add("X-Error-Reason", it) }
            case.requestIdHeader?.let { exchange.responseHeaders.add("x-request-id", it) }
            val bytes = case.body.toByteArray(Charsets.UTF_8)
            exchange.sendResponseHeaders(case.status, bytes.size.toLong())
            exchange.responseBody.write(bytes)
        } catch (error: Throwable) { failure.set(error) }
        finally { exchange.close() }
    }
    server.start()
    val client = TroubleshootingClient(ClientConfig(endpoint = "http://127.0.0.1:${server.address.port}", maxAttempts = 1))
    try {
        for (case in cases) for (asynchronous in listOf(false, true)) {
            selected.set(case)
            if (case.status == 200) {
                val output = if (asynchronous) async { client.inspect() }.await() else client.inspect()
                check(output.detail == "from body") { "$case output detail=${output.detail}" }
                check(output.hasReason() == (case.header != null) && output.reason?.value == case.header) { "$case output reason=${output.reason}" }
                continue
            }
            val actual = if (asynchronous) async { inspectFailure(client) }.await() else inspectFailure(client)
            val expected = case.page?.let { "https://docs.example.test/errors/$it" }
            check(actual.docUrl == expected) { "$case async=$asynchronous URL=${actual.docUrl}" }
            check((actual::class != TroubleshootingException::class) == case.typed) { "$case type=${actual::class}" }
            check(actual.status == case.status && actual.requestId == case.expectedRequestId) { "$case request ID=${actual.requestId}" }
            if (actual is PlainError) {
                check(actual.message == "denied" && !actual.hasMessageValue() && !actual.hasRequestIdValue()) { "$case modeled fields=$actual" }
            }
            if (case.identity == "RequestIdPayloadError") {
                val payload = (actual as RequestIdPayloadError).requestIdValue as JsonObject
                check(payload["requestId"]?.jsonPrimitive?.content == "item-42") { "$case payload=$payload" }
            }
            if (actual is HeaderError) {
                check(actual.hasReason() == (case.header != null) && actual.reason?.value == case.header) { "$case error reason=${actual.reason}" }
            }
            if (case.expectedName != null) {
                check(actual.errorName == case.expectedName && actual.headers["x-crucible-error"]?.singleOrNull() == case.identity) {
                    "$case async=$asynchronous identity/metadata=${actual.errorName}"
                }
            }
        }
        failure.get()?.let { throw AssertionError(it) }
    } finally { client.close(); server.stop(0) }
    println("Kotlin error documentation: ${cases.size * 2} real HTTP cases passed")
}
