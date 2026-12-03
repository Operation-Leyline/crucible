/** The response did not follow the Crucible JSON-over-SSE profile. */
class StreamProtocolError internal constructor(message: String) : RuntimeException(message)
