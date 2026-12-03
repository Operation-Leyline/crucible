package qualification

import example.streams.AttemptFinished
import example.streams.AttemptStarted
import example.streams.ClientConfig
import example.streams.NetworkError
import example.streams.ResponseStream
import example.streams.RuntimeClock
import example.streams.StreamProtocolError
import example.streams.StreamsClient
import example.streams.StreamsException
import example.streams.TelemetryHook
import example.streams.model.HeaderFailure
import example.streams.model.Progress
import example.streams.model.WorkFailed
import io.ktor.client.HttpClient
import io.ktor.client.engine.cio.CIO
import io.ktor.client.plugins.compression.ContentEncoding
import io.ktor.client.plugins.api.createClientPlugin
import java.io.File
import java.io.IOException
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlin.coroutines.CoroutineContext
import kotlin.time.Duration
import kotlin.time.Duration.Companion.milliseconds
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.TimeoutCancellationException
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.toList
import kotlinx.coroutines.flow.take
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.supervisorScope
import kotlinx.coroutines.withTimeout
import kotlinx.coroutines.yield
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
    val signals = File(args[2])
    val legacy = Class.forName("qualification.LegacyConfigCaller")
    val defaults = legacy.getMethod("defaultConfig").invoke(null) as ClientConfig
    check(defaults.maxAttempts == 3 && defaults.maxStreamEventBytes == null)
    val copied = legacy.getMethod("copyWithRetries", ClientConfig::class.java)
        .invoke(null, ClientConfig(maxStreamEventBytes = 256)) as ClientConfig
    check(copied.maxAttempts == 2 && copied.maxStreamEventBytes == 256)
    suspend fun awaitSignal(signal: String, timeout: Duration = 4.seconds) {
        val file = signals.resolve(signal)
        withTimeout(timeout) { while (!file.exists()) delay(10.milliseconds) }
    }
    expect<IllegalArgumentException> { StreamsClient(ClientConfig(endpoint = args[0], maxStreamEventBytes = 255)) }
    HttpClient(CIO) { expectSuccess = true }.use { http ->
        fun client(name: String, limit: Int = 1024 * 1024, timeout: Duration = 6.seconds,
            transport: HttpClient = http, clock: RuntimeClock = RuntimeClock.System,
            telemetry: TelemetryHook? = null) = StreamsClient(
            ClientConfig(endpoint = args[0], httpClient = transport, token = { "token" }, runtimeClock = clock,
                maxAttempts = if (name in setOf("bad-profile", "late", "retry-opening", "retry-opening-io",
                    "unsafe-opening", "transport-failure", "receive-rejected")) 2 else 1,
                maxStreamEventBytes = limit, timeout = timeout, telemetry = telemetry,
                headers = if (name == "stream-defaults") mapOf("Accept" to "application/json", "Accept-Encoding" to "gzip") else emptyMap(),
                middleware = listOf({
                    it.headers["x-case"] = name
                    if (name == "stream-defaults") {
                        it.headers["x-stream-signature"] = "${it.headers["accept"]}|${it.headers["accept-encoding"]}"
                    }
                })))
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
        check(expect<WorkFailed> { client("options-gzip").optionsWatch() }.reason?.value == "broken")
        for (name in listOf("gzip-expanded-limit", "gzip-wire-limit", "gzip-truncated", "gzip-truncated-member",
            "gzip-corrupt", "deflate-corrupt")) {
            val error = expect<StreamsException> { client(name, 256).watch() }
            check(error::class == StreamsException::class && error.status == 503 && error.errorName == "WorkFailed" &&
                error.requestId == "fixture" && error.docUrl?.endsWith("/WorkFailed") == true) { name }
        }
        val deepError = expect<StreamsException> { client("opening-depth").watch() }
        check(deepError::class == StreamsException::class && deepError.status == 503 && deepError.requestId == "fixture")
        val deepDocument = expect<StreamsException> { client("opening-document-depth").watch() }
        check(deepDocument::class == StreamsException::class && deepDocument.status == 421 &&
            deepDocument.errorName == "DocumentFailure" && deepDocument.requestId == "fixture")
        HttpClient(CIO) { ContentEncoding { gzip() } }.use { encoded ->
            val modeled = expect<WorkFailed> { client("plugin-gzip", transport = encoded).watch() }
            check(modeled.status == 503 && modeled.reason?.value == "broken")
            val discarded = expect<StreamsException> { client("plugin-wire-limit", 256, transport = encoded).watch() }
            check(discarded::class == StreamsException::class && discarded.requestId == "fixture")
        }
        expect<WorkFailed> { client("unsafe-opening").publish { topic = "consumer" } }
        check(expect<StreamsException> { client("opening-unknown").watch() }.errorName == "FutureError")
        expect<StreamProtocolError> { client("bad-profile").watch() }
        expect<StreamProtocolError> { client("encoded-success").watch() }
        for (name in listOf("stream-defaults", "quoted-profile")) client(name).watch().use { stream ->
            check((stream.items.toList().single() as Progress.Ready).value == "first")
        }
        client("bound-headers").boundHeaders {
            accepted = "text/event-stream; q=1"
            encoding = "identity;q=1"
        }.use { stream ->
            check((stream.items.toList().single() as Progress.Ready).value == "first")
        }
        for (name in listOf("duplicate-key", "depth", "control-without-data")) client(name).watch().use { stream ->
            expect<StreamProtocolError> { stream.items.toList() }
        }
        client("retry-opening").watch().use { stream ->
            check((stream.items.toList().single() as Progress.Ready).value == "first")
        }
        val retryDelays = mutableListOf<Duration>()
        val retryClock = object : RuntimeClock by RuntimeClock.System {
            override suspend fun sleep(duration: Duration) { retryDelays.add(duration) }
        }
        client("retry-opening-io", clock = retryClock).watch().use { stream ->
            check((stream.items.toList().single() as Progress.Ready).value == "first")
        }
        check(retryDelays == listOf(2.seconds)) { "Retry-After on an incomplete opening body" }
        for (name in listOf("crlf-over-limit", "heartbeat-crlf-over-limit")) client(name, 256).watch().use { stream ->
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
        client("transport-failure").watch().use { stream ->
            val items = mutableListOf<Progress>()
            expect<NetworkError> {
                stream.items.collect {
                    items.add(it)
                    signals.resolve("transport-failure-item").createNewFile()
                }
            }
            check((items.single() as Progress.Ready).value == "first")
        }
        val unused = client("early-close").watch()
        unused.close()
        expect<CancellationException> { unused.items.toList() }
        client("blocked-close").watch().use { stream ->
            val first = CompletableDeferred<Progress>()
            val job = launch { stream.items.collect { first.complete(it) } }
            check((withTimeout(3.seconds) { first.await() } as Progress.Ready).value == "first")
            expect<IllegalStateException> { stream.items.toList() }
            check(job.isActive && !signals.resolve("blocked-close-closed").exists())
            job.cancelAndJoin()
        }
        client("collector-close").watch().use { stream ->
            val first = CompletableDeferred<Progress>()
            val cancelled = CompletableDeferred<Unit>()
            val unblock = CountDownLatch(1)
            val collector = launch(Dispatchers.Unconfined) {
                expect<CancellationException> { stream.items.collect { first.complete(it) } }
                cancelled.complete(Unit)
                check(unblock.await(8, TimeUnit.SECONDS))
            }
            try {
                check((withTimeout(4.seconds) { first.await() } as Progress.Ready).value == "first")
                yield()
                val closing = launch(Dispatchers.Default) { stream.close() }
                withTimeout(4.seconds) { cancelled.await() }
                awaitSignal("collector-close-closed")
                check(collector.isActive)
                unblock.countDown()
                withTimeout(4.seconds) { closing.join(); collector.join() }
            } finally {
                unblock.countDown()
                collector.cancel()
            }
        }
        val one = client("take-one").watch().items.take(1).toList().single()
        check((one as Progress.Ready).value == "first")
        awaitSignal("take-one-closed")
        for (name in listOf("queued-close", "queued-deadline", "queued-owner-cancel")) {
            val case = client(name, timeout = if (name == "queued-deadline") 5.seconds else 30.seconds)
            val opened = CompletableDeferred<ResponseStream<Progress>>()
            val owner = if (name == "queued-owner-cancel") launch {
                opened.complete(case.watch())
                awaitCancellation()
            } else null
            val ownerCause = CancellationException("fixture cancelled the opening scope")
            (if (owner != null) withTimeout(6.seconds) { opened.await() } else case.watch()).use { stream ->
                val pending = Channel<Runnable>(Channel.UNLIMITED)
                val dispatcher = object : CoroutineDispatcher() {
                    override fun dispatch(context: CoroutineContext, block: Runnable) {
                        if (!pending.trySend(block).isSuccess) Dispatchers.Default.dispatch(context, block)
                    }
                }
                val collector = launch(dispatcher) {
                    val collect: suspend () -> Unit = { stream.items.collect { error("an ended stream emitted an item") } }
                    if (name == "queued-deadline") expect<TimeoutCancellationException> { collect() }
                    else {
                        val error = expect<CancellationException> { collect() }
                        val message = if (owner == null) "response stream closed" else ownerCause.message
                        check(error !is TimeoutCancellationException && error.message == message)
                    }
                }
                try {
                    withTimeout(4.seconds) { pending.receive() }.run()
                    val handedOff = withTimeout(4.seconds) { pending.receive() }
                    try {
                        if (name == "queued-close") stream.close()
                        if (owner != null) {
                            owner.cancel(ownerCause)
                            withTimeout(4.seconds) { owner.join() }
                        }
                        awaitSignal("$name-closed", 8.seconds)
                    } finally { handedOff.run() }
                    withTimeout(4.seconds) { collector.join() }
                } finally {
                    collector.cancel()
                    pending.close()
                    while (true) (pending.tryReceive().getOrNull() ?: break).run()
                    owner?.cancel()
                }
            }
        }
        val failure = IOException("receive plugin rejected the response")
        val reject = createClientPlugin("RejectStream") { onResponse { throw failure } }
        HttpClient(CIO) { install(reject) }.use { rejecting ->
            val error = expect<IOException> { client("receive-rejected", transport = rejecting).watch() }
            check(error === failure)
            awaitSignal("receive-rejected-closed")
        }
        client("deadline", timeout = 5.seconds).watch().use { stream ->
            val first = CompletableDeferred<Unit>()
            val resume = CompletableDeferred<Unit>()
            val collector = async {
                expect<TimeoutCancellationException> {
                    stream.items.collect {
                        first.complete(Unit)
                        resume.await()
                    }
                }
            }
            try {
                withTimeout(4.seconds) { first.await() }
                awaitSignal("deadline-closed", 8.seconds)
                resume.complete(Unit)
                withTimeout(3.seconds) { collector.await() }
            } finally {
                collector.cancel()
            }
        }
        val opening = launch { client("opening-cancel").watch().close() }
        awaitSignal("opening-cancel-started")
        opening.cancelAndJoin()
        val errorOpening = launch { client("opening-error-cancel").watch().close() }
        awaitSignal("opening-error-cancel-started")
        errorOpening.cancelAndJoin()
        awaitSignal("opening-error-cancel-closed")
        supervisorScope {
            val clockError = IllegalStateException("telemetry clock failed")
            val brokenClock = object : RuntimeClock by RuntimeClock.System {
                override fun now(): Duration = throw clockError
            }
            val error = expect<IllegalStateException> {
                withTimeout(4.seconds) {
                    client("trace-clock-failed", clock = brokenClock, telemetry = object : TelemetryHook {}).watch()
                }
            }
            check(error === clockError)
        }
        var sentAfterDeadline = 0
        val observeSend = createClientPlugin("ObserveSend") { onRequest { _, _ -> sentAfterDeadline++ } }
        HttpClient(CIO) { install(observeSend) }.use { observed ->
            var hookRan = false
            val hook = object : TelemetryHook {
                override fun attemptStarted(event: AttemptStarted) {
                    hookRan = true
                    // This runBlocking event loop cannot deliver the timeout during the hook.
                    Thread.sleep(2200)
                }
            }
            expect<TimeoutCancellationException> {
                client("expired-before-send", timeout = 2.seconds, transport = observed, telemetry = hook).watch()
            }
            check(hookRan && sentAfterDeadline == 0) { "deadline expired before entering the send pipeline" }
        }
        for ((name, status) in listOf("slow-opening-telemetry" to 200, "slow-failed-telemetry" to 503)) {
            val hookEntered = CompletableDeferred<Unit>()
            val releaseHook = CountDownLatch(1)
            val timeout = 8.seconds
            val slowTelemetry = object : TelemetryHook {
                override fun attemptFinished(event: AttemptFinished) {
                    if (event.status == status) {
                        hookEntered.complete(Unit)
                        check(releaseHook.await(16, TimeUnit.SECONDS))
                    }
                }
            }
            val release = launch(Dispatchers.Default) {
                hookEntered.await()
                delay(timeout + 100.milliseconds)
                releaseHook.countDown()
            }
            try {
                expect<TimeoutCancellationException> {
                    client(name, timeout = timeout, telemetry = slowTelemetry).watch().close()
                }
                check(hookEntered.isCompleted)
            } finally {
                releaseHook.countDown()
                release.cancelAndJoin()
            }
        }
    }
    println("Kotlin response streaming qualification passed")
}
