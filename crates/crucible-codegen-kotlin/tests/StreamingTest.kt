package qualification

import example.streams.ClientConfig
import example.streams.StreamProtocolError
import example.streams.StreamsClient
import example.streams.StreamsException
import example.streams.model.HeaderFailure
import example.streams.model.Progress
import example.streams.model.WorkFailed
import io.ktor.client.HttpClient
import io.ktor.client.engine.cio.CIO
import java.io.File
import kotlin.time.Duration
import kotlin.time.Duration.Companion.milliseconds
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.TimeoutCancellationException
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.toList
import kotlinx.coroutines.flow.take
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.boolean
import kotlinx.serialization.json.int
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive

private suspend inline fun <reified T : Throwable> expect(block: () -> Unit): T {
    try { block() }
    catch (error: Throwable) {
        if (error is T) return error
        throw error
    }
    error("expected ${T::class.simpleName}")
}

fun main(args: Array<String>) = runBlocking {
    HttpClient(CIO) { expectSuccess = true }.use { http ->
        fun client(name: String, limit: Int = 1024 * 1024, timeout: Duration = 6.seconds) = StreamsClient(
            ClientConfig(endpoint = args[0], httpClient = http, token = { "token" },
                maxAttempts = if (name in setOf("bad-profile", "late", "retry-opening", "unsafe-opening")) 2 else 1,
                maxStreamEventBytes = limit, timeout = timeout, middleware = listOf({ it.headers["x-case"] = name })))
        val cases = Json.parseToJsonElement(File(args[1]).readText()).jsonObject.getValue("cases").jsonArray
        for (vector in cases) {
            val test = vector.jsonObject
            val name = test.getValue("name").jsonPrimitive.content
            val limit = test["limit"]?.jsonPrimitive?.int ?: 1024 * 1024
            client(name, limit).watch().use { stream ->
                check(stream.metadata.status == 200) { name }
                val items = mutableListOf<Progress>()
                if (test.getValue("valid").jsonPrimitive.boolean) stream.items.toList(items)
                else expect<StreamProtocolError> { stream.items.toList(items) }
                check(items.size == test.getValue("items").jsonPrimitive.int) { name }
                if (name == "multiline-cr") check((items[0] as Progress.Ready).value == "café")
                if (name == "unknown-union") check((items[0] as Progress.UnknownVariant).name == "future")
            }
        }
        client("multi").publish { topic = "consumer" }.use { stream ->
            check(stream.items.toList().map { (it as Progress.Ready).value } == listOf("first", "second"))
        }
        for (name in listOf("opening", "gzip", "gzip-concat", "gzip-stored", "gzip-dynamic", "deflate")) {
            val error = expect<WorkFailed> { client(name).watch() }
            check(error.status == 503 && error.requestId == "fixture" && error.messageValue == "opening" &&
                error.reason?.value == "broken" && error.docUrl?.endsWith("/WorkFailed/reason-broken") == true) { name }
        }
        for (name in listOf("gzip-expanded-limit", "gzip-wire-limit", "gzip-truncated", "gzip-truncated-member", "gzip-corrupt")) {
            val error = expect<StreamsException> { client(name, 256).watch() }
            check(error::class == StreamsException::class && error.status == 503 && error.errorName == "WorkFailed" &&
                error.requestId == "fixture" && error.docUrl?.endsWith("/WorkFailed") == true) { name }
        }
        val deepError = expect<StreamsException> { client("opening-depth").watch() }
        check(deepError::class == StreamsException::class && deepError.status == 503 && deepError.requestId == "fixture")
        expect<WorkFailed> { client("unsafe-opening").publish { topic = "consumer" } }
        check(expect<StreamsException> { client("opening-unknown").watch() }.errorName == "FutureError")
        expect<StreamProtocolError> { client("bad-profile").watch() }
        for (name in listOf("duplicate-key", "depth")) client(name).watch().use { stream ->
            expect<StreamProtocolError> { stream.items.toList() }
        }
        client("retry-opening").watch().use { stream ->
            check((stream.items.toList().single() as Progress.Ready).value == "first")
        }
        client("crlf-over-limit", 256).watch().use { stream ->
            expect<StreamProtocolError> { stream.items.take(1).toList() }
        }
        for (name in listOf("bare-cr-at-limit", "crlf-at-limit")) client(name, 256).watch().use { stream ->
            check((stream.items.toList().single() as Progress.Ready).value?.isNotEmpty() == true) { name }
        }
        client("late").watch().use { stream ->
            val items = mutableListOf<Progress>()
            val error = expect<HeaderFailure> { stream.items.toList(items) }
            check(items.size == 1 && (items[0] as Progress.Ready).value == "first")
            check(error.status == 409 && error.reason.value == "broken" && error.messageValue == "late")
        }
        client("late-malformed").watch().use { stream ->
            val items = mutableListOf<Progress>()
            expect<StreamProtocolError> { stream.items.toList(items) }
            check((items.single() as Progress.Ready).value == "first")
        }
        val unused = client("early-close").watch()
        unused.close()
        expect<CancellationException> { unused.items.toList() }
        client("blocked-close").watch().use { stream ->
            val first = CompletableDeferred<Progress>()
            val job = launch { stream.items.collect { first.complete(it) } }
            check((withTimeout(3.seconds) { first.await() } as Progress.Ready).value == "first")
            job.cancelAndJoin()
        }
        client("deadline", timeout = 1.seconds).watch().use { stream ->
            delay(1300.milliseconds)
            expect<TimeoutCancellationException> { stream.items.toList() }
        }
        val opening = launch { client("opening-cancel").watch().close() }
        val openingStarted = File(args[2])
        withTimeout(3.seconds) { while (!openingStarted.exists()) delay(10.milliseconds) }
        opening.cancelAndJoin()
    }
    println("Kotlin response streaming qualification passed")
}
