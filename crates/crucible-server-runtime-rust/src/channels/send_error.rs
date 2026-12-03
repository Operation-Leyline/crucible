use crucible_wire::channel::MessageError;

use super::PushError;

/// Why a typed send did not deliver.
#[derive(Debug)]
#[non_exhaustive]
pub enum SendError {
    /// The connection is closed (`GoneException` on API Gateway): drop the
    /// service's record of it.
    Closed,
    /// The message breaks the model or the 128 KB limit; nothing was sent.
    Message(MessageError),
    Failed(Box<dyn std::error::Error + Send + Sync>),
}

impl std::fmt::Display for SendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Closed => f.write_str("the connection is closed"),
            Self::Message(error) => write!(f, "{error}"),
            Self::Failed(error) => write!(f, "the send failed: {error}"),
        }
    }
}

impl std::error::Error for SendError {}

impl From<MessageError> for SendError {
    fn from(error: MessageError) -> Self {
        Self::Message(error)
    }
}

impl From<PushError> for SendError {
    fn from(error: PushError) -> Self {
        match error {
            PushError::Gone => Self::Closed,
            PushError::Failed(error) => Self::Failed(error),
        }
    }
}
