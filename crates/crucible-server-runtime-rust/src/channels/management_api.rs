use std::future::Future;
use std::pin::Pin;

use super::{PushError, Pusher};

/// API Gateway's Management API for WebSocket connections, as the Lambda host
/// needs it. Implement it over the AWS SDK's `apigatewaymanagement` client:
/// `post_to_connection` is `PostToConnection` and answers [`PushError::Gone`]
/// for a `GoneException`; `delete_connection` is `DeleteConnection`.
pub trait ManagementApi: Send + Sync + 'static {
    fn post_to_connection<'a>(
        &'a self,
        connection_id: &'a str,
        data: Vec<u8>,
    ) -> Pin<Box<dyn Future<Output = Result<(), PushError>> + Send + 'a>>;

    fn delete_connection<'a>(
        &'a self,
        connection_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), PushError>> + Send + 'a>>;
}

/// A [`Pusher`] over the Management API: the typed sender's way to a
/// connection on the Lambda host, from a handler or from any other request.
pub struct ManagementApiPusher<M>(pub M);

impl<M: ManagementApi> Pusher for ManagementApiPusher<M> {
    fn push<'a>(
        &'a self,
        connection_id: &'a str,
        text: String,
    ) -> Pin<Box<dyn Future<Output = Result<(), PushError>> + Send + 'a>> {
        Box::pin(async move {
            // The API takes 128 KB and splits it into 32 KB frames itself.
            if text.len() > crucible_wire::channel::MAX_MESSAGE_BYTES {
                return Err(PushError::Failed(
                    "the message is over the 128 KB limit".into(),
                ));
            }
            self.0
                .post_to_connection(connection_id, text.into_bytes())
                .await
        })
    }

    fn close<'a>(
        &'a self,
        connection_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), PushError>> + Send + 'a>> {
        self.0.delete_connection(connection_id)
    }
}
