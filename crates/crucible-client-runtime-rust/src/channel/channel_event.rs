use crucible_wire::channel::MessageError;

/// What a channel's stream yields.
#[derive(Debug)]
#[non_exhaustive]
pub enum ChannelEvent<S> {
    /// A validated message from the service.
    Message(S),
    /// A message that was not one the model allows; it was dropped and the
    /// connection stays open.
    Invalid(MessageError),
    /// The connection ended; the client is reconnecting with back-off.
    Disconnected(String),
    /// A new connection is open after a [`Disconnected`](Self::Disconnected).
    /// The transport replays nothing: catch up as the service defines.
    Reconnected,
    /// The client stopped for good: closed, refused on a reconnect, or out
    /// of attempts. The stream ends after it.
    Closed(Option<String>),
}
