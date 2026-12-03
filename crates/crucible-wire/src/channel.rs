//! What a channel's server and client share: its static description, the
//! message limits, and the one way a message is read and written (JSON union,
//! validated, size bounded) in both directions.

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::validate::{Rejection, Validate, Validator};

/// The most a message may weigh after reassembly, in bytes (128 KB).
pub const MAX_MESSAGE_BYTES: usize = 128 * 1024;

/// The most one WebSocket frame may weigh on API Gateway (32 KB). A larger
/// message travels in several frames.
pub const MAX_FRAME_BYTES: usize = 32 * 1024;

/// A channel, as generated code describes it. `'static` data, like an
/// operation's.
#[derive(Debug)]
#[non_exhaustive]
pub struct ChannelInfo {
    /// The channel's shape id, `namespace#Name`.
    pub id: &'static str,
    pub name: &'static str,
    /// The literal URI path the connection is made on.
    pub path: &'static str,
    /// `internal` in the model.
    pub internal: bool,
    /// The name of the hidden operation that runs the handshake through the
    /// framework's pipeline: authentication, permissions and middleware.
    pub connect: &'static str,
    pub client_message: &'static str,
    pub server_message: &'static str,
}

impl ChannelInfo {
    #[allow(clippy::too_many_arguments)]
    pub const fn new(
        id: &'static str,
        name: &'static str,
        path: &'static str,
        internal: bool,
        connect: &'static str,
        client_message: &'static str,
        server_message: &'static str,
    ) -> Self {
        Self {
            id,
            name,
            path,
            internal,
            connect,
            client_message,
            server_message,
        }
    }
}

/// Why a message was not read or written.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MessageError {
    /// Over [`MAX_MESSAGE_BYTES`].
    TooLarge { size: usize },
    /// Not JSON, or not the message union.
    Malformed(String),
    /// A union and payload that break the model's constraints.
    Invalid(Rejection),
}

impl std::fmt::Display for MessageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooLarge { size } => write!(
                f,
                "message of {size} bytes is over the {MAX_MESSAGE_BYTES} byte limit"
            ),
            Self::Malformed(reason) => write!(f, "malformed message: {reason}"),
            Self::Invalid(rejection) => write!(f, "invalid message: {rejection}"),
        }
    }
}

impl std::error::Error for MessageError {}

/// Reads one message: bounded, JSON, then checked against the model.
pub fn decode<T: DeserializeOwned + Validate>(bytes: &[u8]) -> Result<T, MessageError> {
    if bytes.len() > MAX_MESSAGE_BYTES {
        return Err(MessageError::TooLarge { size: bytes.len() });
    }
    let message: T = crate::object::from_slice(bytes)
        .map_err(|error| MessageError::Malformed(error.to_string()))?;
    Validator::check(&message).map_err(MessageError::Invalid)?;
    Ok(message)
}

/// Writes one message: checked against the model, then bounded.
pub fn encode<T: Serialize + Validate>(message: &T) -> Result<String, MessageError> {
    Validator::check(message).map_err(MessageError::Invalid)?;
    let text = serde_json::to_string(message)
        .map_err(|error| MessageError::Malformed(error.to_string()))?;
    if text.len() > MAX_MESSAGE_BYTES {
        return Err(MessageError::TooLarge { size: text.len() });
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq)]
    struct Hello {
        name: String,
    }

    impl Validate for Hello {
        fn validate(&self, validator: &mut Validator) {
            validator.at("name", |validator| {
                if self.name.is_empty() {
                    validator.fail("must not be empty");
                }
            });
        }
    }

    #[test]
    fn reads_and_writes_valid_messages() {
        let hello: Hello = decode(br#"{"name":"runner"}"#).unwrap();
        assert_eq!(encode(&hello).unwrap(), r#"{"name":"runner"}"#);
    }

    #[test]
    fn refuses_invalid_malformed_and_oversize_messages() {
        assert!(matches!(
            decode::<Hello>(br#"{"name":""}"#),
            Err(MessageError::Invalid(_))
        ));
        assert!(matches!(
            decode::<Hello>(b"not json"),
            Err(MessageError::Malformed(_))
        ));
        let big = format!(r#"{{"name":"{}"}}"#, "x".repeat(MAX_MESSAGE_BYTES));
        assert!(matches!(
            decode::<Hello>(big.as_bytes()),
            Err(MessageError::TooLarge { .. })
        ));
        let hello = Hello {
            name: "x".repeat(MAX_MESSAGE_BYTES),
        };
        assert!(matches!(encode(&hello), Err(MessageError::TooLarge { .. })));
        assert!(matches!(
            encode(&Hello {
                name: String::new()
            }),
            Err(MessageError::Invalid(_))
        ));
    }
}
