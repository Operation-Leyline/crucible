package qualification

import example.streams.ClientConfig

object LegacyConfigCaller {
    @JvmStatic fun defaultConfig(): ClientConfig = ClientConfig()

    @JvmStatic fun copyWithRetries(config: ClientConfig): ClientConfig = config.copy(maxAttempts = 2)
}
