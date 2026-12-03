use crucible_wire::channel::MessageError;

/// Why a channel call failed.
#[derive(Debug)]
#[non_exhaustive]
pub enum ChannelError {
    /// The address, header or credentials could not make a request.
    Invalid(String),
    /// The service refused the handshake with this status (a 401 for
    /// credentials it did not accept): the connection never opened.
    Refused { status: u16, body: String },
    /// The socket could not be opened or broke.
    Transport(String),
    /// A message breaks the model or the 128 KB limit; nothing was sent.
    Message(MessageError),
    /// The client is between connections: the reconnect is under way and a
    /// message sent now would be lost, so it is refused.
    NotConnected,
    /// The client was closed or gave up reconnecting.
    Closed,
}

impl std::fmt::Display for ChannelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(reason) => write!(f, "invalid channel request: {reason}"),
            Self::Refused { status, body } => {
                write!(
                    f,
                    "the service refused the connection with status {status}: {body}"
                )
            }
            Self::Transport(reason) => write!(f, "channel transport failed: {reason}"),
            Self::Message(error) => write!(f, "{error}"),
            Self::NotConnected => f.write_str("the channel is reconnecting"),
            Self::Closed => f.write_str("the channel is closed"),
        }
    }
}

impl std::error::Error for ChannelError {}

impl From<MessageError> for ChannelError {
    fn from(error: MessageError) -> Self {
        Self::Message(error)
    }
}
