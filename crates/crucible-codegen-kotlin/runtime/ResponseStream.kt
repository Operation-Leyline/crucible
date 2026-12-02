import io.ktor.http.ContentType
import io.ktor.utils.io.ByteReadChannel
import io.ktor.utils.io.readAvailable
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.sync.Mutex
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/** An opened response with one consumer. Close it even when it has never been collected. */
class ResponseStream<T : Any> internal constructor(
    val metadata: Metadata,
    private val checkDeadline: suspend () -> Unit,
    private val stopTransport: () -> Unit,
) : AutoCloseable {
    /** The opening HTTP status and headers. */
    data class Metadata(val status: Int, val headers: Map<String, List<String>>)

    private val claimed = Mutex()
    private enum class End { Closed, Finished }
    private val end = MutableStateFlow<End?>(null)
    private val demand = Channel<Unit>(Channel.CONFLATED)
    private val response = Channel<T>()

    /**
     * Reads one typed item at a time. A terminal service error is thrown with its modeled type.
     * Collection releases the response on completion, early exit, failure or cancellation.
     */
    val items: Flow<T> = flow {
        check(claimed.tryLock()) { "A response stream has one consumer" }
        try {
            while (true) {
                // An exiting worker may leave no receiver. Its outcome arrives on response.
                demand.trySend(Unit)
                val result = response.receiveCatching()
                result.exceptionOrNull()?.let { throw it }
                val value = result.getOrNull() ?: break
                checkDeadline()
                if (end.value == End.Closed) throw CancellationException("response stream closed")
                emit(value)
            }
        } finally { close() }
    }

    /** Releases the HTTP response and interrupts a pending collection. */
    override fun close() {
        if (!end.compareAndSet(null, End.Closed)) return
        val error = CancellationException("response stream closed")
        // Channel cancellation may resume an unconfined collector inline.
        stopTransport()
        demand.cancel(error)
        response.cancel(error)
    }

    internal fun finish(error: Throwable?) {
        if (!end.compareAndSet(null, End.Finished)) return
        demand.close(error)
        response.close(error)
    }

    internal suspend fun consume(input: ByteReadChannel, limit: Int, parse: (String) -> JsonElement,
        decode: (JsonObject) -> T, decodeError: (String, Int, JsonObject) -> ServiceError) {
        val reader = Reader(input, limit, checkDeadline, parse, decode, decodeError)
        for (ignored in demand) {
            val item = try { reader.next() } finally { checkDeadline() }
            if (item == null) return
            response.send(item)
        }
    }

    private class Reader<T : Any>(
        private val input: ByteReadChannel,
        private val limit: Int,
        private val checkDeadline: suspend () -> Unit,
        private val parse: (String) -> JsonElement,
        private val decode: (JsonObject) -> T,
        private val decodeError: (String, Int, JsonObject) -> ServiceError,
    ) {
        private val buffer = ByteArray(4096)
        private var offset = 0
        private var available = 0
        private var line = ByteArray(minOf(256, limit))
        private var length = 0
        private var bytes = 0
        private var crBytes = 0
        private var skipLf = false
        private var first = true
        private var terminal = false
        private var terminalError: ServiceError? = null
        private var event = ""
        private val data = StringBuilder()

        private suspend fun read(): Int {
            if (available < 0) return -1
            while (offset == available) {
                checkDeadline()
                available = input.readAvailable(buffer, 0, buffer.size)
                input.closedCause?.let { throw it }
                if (available < 0) return -1
                offset = 0
            }
            return buffer[offset++].toInt() and 255
        }

        suspend fun next(): T? {
            while (true) {
                val byte = read()
                if (byte < 0) {
                    if (!terminal) throw StreamProtocolError("EOF without terminal")
                    terminalError?.let { throw it }
                    return null
                }
                if (skipLf) {
                    skipLf = false
                    if (byte == 10) {
                        if (crBytes == limit) throw StreamProtocolError("frame exceeds byte limit")
                        if (bytes != 0) bytes++
                        continue
                    }
                }
                if (terminal) throw StreamProtocolError("bytes after terminal")
                if (bytes == limit) throw StreamProtocolError("frame exceeds byte limit")
                bytes++
                if (byte != 10 && byte != 13) {
                    if (length == line.size) line = line.copyOf(minOf(2L * length, limit.toLong()).toInt())
                    line[length++] = byte.toByte()
                    continue
                }
                skipLf = byte == 13
                crBytes = bytes
                val text = lineText()
                if (text.isNotEmpty()) {
                    val field = text.substringBefore(':')
                    val value = text.substringAfter(':', "").removePrefix(" ")
                    when (field) {
                        "event" -> event = value
                        "data" -> data.append(value).append('\n')
                    }
                    continue
                }
                if (skipLf && crBytes == limit && data.isNotEmpty()) {
                    // At the exact limit, account for CRLF before exposing the event.
                    val following = read()
                    if (following == 10) throw StreamProtocolError("frame exceeds byte limit")
                    if (following >= 0) offset--
                    skipLf = false
                }
                val type = event
                event = ""
                bytes = 0
                if (data.isEmpty()) {
                    if (type.isNotEmpty() && type != "message") throw StreamProtocolError("control without data")
                    continue
                }
                val json = data.substring(0, data.length - 1)
                val value = try {
                    checkStreamJson(json)
                    parse(json) as JsonObject
                }
                    catch (_: Exception) { throw StreamProtocolError("expected JSON object") }
                data.setLength(0)
                when (type) {
                    "", "message" -> return try { decode(value) }
                        catch (_: Exception) { throw StreamProtocolError("invalid item") }
                    "crucible.complete" -> {
                        if (value.isNotEmpty()) throw StreamProtocolError("invalid completion")
                        terminal = true
                    }
                    "crucible.error" -> {
                        terminalError = error(value)
                        terminal = true
                    }
                    else -> throw StreamProtocolError("unknown event")
                }
            }
        }

        private fun lineText(): String {
            val text = try { line.decodeToString(endIndex = length, throwOnInvalidSequence = true) }
                catch (_: Exception) { throw StreamProtocolError("invalid UTF-8") }
            length = 0
            if (!first) return text
            first = false
            return text.removePrefix("\ufeff")
        }

        private fun error(value: JsonObject): ServiceError {
            try {
                val type = value["type"] as JsonPrimitive
                val status = value["status"] as JsonPrimitive
                val code = status.content.toInt()
                if (!type.isString || type.content.isEmpty() || status.isString ||
                    status.content != code.toString() || code !in 400..599)
                    throw StreamProtocolError("invalid error envelope")
                return decodeError(type.content, code, value["error"] as JsonObject)
            } catch (_: Exception) { throw StreamProtocolError("invalid error envelope") }
        }
    }

    internal companion object {
        fun requireProfile(headers: Map<String, List<String>>) {
            val header = headers["content-type"]?.singleOrNull()
                ?: throw StreamProtocolError("expected Crucible SSE profile")
            val media = try { ContentType.parse(header) }
                catch (_: Exception) { throw StreamProtocolError("invalid stream media type") }
            val profiles = media.parameters.filter { it.name.equals("crucible-stream", true) }
            val charsets = media.parameters.filter { it.name.equals("charset", true) }
            if (!media.contentType.equals("text", true) || !media.contentSubtype.equals("event-stream", true) ||
                profiles.singleOrNull()?.value != "1" || charsets.size > 1 ||
                charsets.any { !it.value.equals("utf-8", true) })
                throw StreamProtocolError("expected Crucible SSE profile 1 and UTF-8")
            headers["content-encoding"]?.let { encodings ->
                if (encodings.singleOrNull()?.trim()?.equals("identity", true) != true)
                    throw StreamProtocolError("encoded response streams are unsupported")
            }
        }

        suspend fun openingBody(input: ByteReadChannel, encodings: List<String>?, limit: Int): ByteArray? {
            var buffer = ByteArray(minOf(4096, limit))
            var size = 0
            val extra = ByteArray(1)
            while (true) {
                val count = if (size == limit) input.readAvailable(extra, 0, 1)
                    else input.readAvailable(buffer, size, buffer.size - size)
                input.closedCause?.let { throw it }
                if (count < 0) break
                if (size == limit && count != 0) return null
                size += count
                if (size < limit && size == buffer.size)
                    buffer = buffer.copyOf(minOf(buffer.size * 2L, limit.toLong()).toInt())
            }
            currentCoroutineContext().ensureActive()
            val encoding = encodings?.let { it.singleOrNull() ?: return null } ?: "identity"
            return StreamCompression.decode(buffer.copyOf(size), encoding.trim().lowercase(), limit)
        }
    }
}

internal fun checkStreamJson(json: String) {
    // The normal codec parses syntax. Check depth before parsing and
    // detect repeated keys before kotlinx.serialization coalesces them.
    val containers = mutableListOf<MutableSet<String>?>()
    var start = -1
    var escaped = false
    for (index in json.indices) {
        val char = json[index]
        if (start >= 0) {
            if (escaped) escaped = false
            else if (char == '\\') escaped = true
            else if (char == '"') {
                containers.lastOrNull()?.let { keys ->
                    var next = index + 1
                    while (next < json.length && json[next] in " \t\r\n") next++
                    if (json.getOrNull(next) == ':')
                        require(keys.add(Json.decodeFromString<String>(json.substring(start, index + 1))))
                }
                start = -1
            }
            continue
        }
        when (char) {
            '"' -> start = index
            '{', '[' -> {
                require(containers.size < 255)
                containers.add(if (char == '{') HashSet() else null)
            }
            '}', ']' -> containers.removeAt(containers.lastIndex)
        }
    }
}
