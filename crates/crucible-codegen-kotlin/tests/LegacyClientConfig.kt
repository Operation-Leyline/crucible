package example.streams

import io.ktor.client.HttpClient
import kotlin.time.Duration
import kotlin.time.Duration.Companion.milliseconds
import kotlin.time.Duration.Companion.seconds

// The pre-streaming public constructor and generated copy signature.
data class ClientConfig(
    val endpoint: String? = null,
    val httpClient: HttpClient? = null,
    val token: (suspend () -> String?)? = null,
    val maxAttempts: Int = 3,
    val timeout: Duration = 30.seconds,
    val baseDelay: Duration = 100.milliseconds,
    val maxDelay: Duration = 20.seconds,
    val headers: Map<String, String> = emptyMap(),
    val middleware: List<suspend (Request) -> Unit> = emptyList(),
    val retryMode: RetryMode = RetryMode.LEGACY,
    val telemetry: TelemetryHook? = null,
    val runtimeClock: RuntimeClock = RuntimeClock.System,
)
