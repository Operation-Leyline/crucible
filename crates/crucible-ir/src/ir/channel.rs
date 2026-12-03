use crate::ShapeId;
use crate::ir::{DocNotes, Requirements};

/// A WebSocket connection with named JSON unions in both directions.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Channel {
    pub id: ShapeId,
    pub internal: bool,
    pub path: String,
    pub docs: Option<String>,
    pub notes: DocNotes,
    /// Effective authentication schemes, settled at connect time.
    pub auth: Vec<ShapeId>,
    /// Declared `anonymous`: the connection takes no credential. Empty `auth`
    /// alone does not say so, since a service may authenticate outside the model.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub anonymous: bool,
    /// Typed permission checks on the connection handshake.
    #[serde(default, skip_serializing_if = "Requirements::is_undeclared")]
    pub requirements: Requirements,
    pub client_message: ShapeId,
    pub server_message: ShapeId,
}

impl Channel {
    /// Reassembled message size supported by the HTTP and API Gateway designs.
    pub const MAX_MESSAGE_BYTES: usize = 128 * 1024;

    pub fn message_roots(&self) -> [&ShapeId; 2] {
        [&self.client_message, &self.server_message]
    }
}
