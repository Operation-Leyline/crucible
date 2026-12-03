use crucible_wire::channel::MessageError;

use crate::error::Error;

/// Why a message was not handled.
#[derive(Debug)]
pub enum Fault {
    /// The message broke the model, the size limit or the JSON encoding.
    /// The host closes the connection.
    Message(MessageError),
    /// The service's handler failed.
    Handler(Error),
}
