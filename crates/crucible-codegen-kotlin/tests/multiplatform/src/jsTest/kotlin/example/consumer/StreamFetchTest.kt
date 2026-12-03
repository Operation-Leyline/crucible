package example.consumer

import example.weather.ClientConfig
import example.weather.WeatherClient
import example.weather.model.StreamOpenError
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith

class StreamFetchTest {
    @Test fun fetchDecodesCompressedOptionsOpeningError() = realTest {
        val config = ClientConfig(endpoint = WEATHER_ENDPOINT, token = { "local-token" }, maxAttempts = 1)
        WeatherClient(config).use { client ->
            val error = assertFailsWith<StreamOpenError> { client.streamOptions() }
            assertEquals(503, error.status)
            assertEquals("try later", error.details)
            assertEquals("options-fixture", error.requestId)
            assertEquals(listOf("gzip"), error.headers["content-encoding"])
        }
    }
}
