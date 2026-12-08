use std::sync::Arc;

use crate::context::Context;

use super::{PushError, Pusher};

/// One open connection, as a handler sees it: its id, the request context of
/// its handshake (the principal authentication attached, for the HTTP host;
/// on Lambda a context built per event, see [`ApiGatewayAuthorizer`](super::ApiGatewayAuthorizer))
/// and the way to push to it.
#[derive(Clone)]
pub struct Connection {
    id: Arc<str>,
    context: Arc<Context>,
    pusher: Arc<dyn Pusher>,
}

impl Connection {
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn new(
        id: impl Into<Arc<str>>,
        context: Arc<Context>,
        pusher: Arc<dyn Pusher>,
    ) -> Self {
        Self {
            id: id.into(),
            context,
            pusher,
        }
    }

    /// The id to push to: the host's own on HTTP, API Gateway's
    /// `connectionId` on Lambda.
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn context(&self) -> &Arc<Context> {
        &self.context
    }

    pub fn pusher(&self) -> &Arc<dyn Pusher> {
        &self.pusher
    }

    /// Closes this connection.
    pub async fn close(&self) -> Result<(), PushError> {
        self.pusher.close(&self.id).await
    }
}

impl std::fmt::Debug for Connection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connection").field("id", &self.id).finish()
    }
}
