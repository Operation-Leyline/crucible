/** The response did not follow the Crucible JSON-over-SSE profile. */
public final class StreamProtocolError extends RuntimeException {
  private static final long serialVersionUID = 1L;

  StreamProtocolError(String message) { super(message); }
}
