use std::future::Future;
use std::pin::Pin;

/// Why a push did not reach a connection.
#[derive(Debug)]
#[non_exhaustive]
pub enum PushError {
    /// The connection is closed or unknown: API Gateway's `GoneException`, or
    /// a socket this host no longer holds. The service drops its record.
    Gone,
    Failed(Box<dyn std::error::Error + Send + Sync>),
}

impl std::fmt::Display for PushError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Gone => f.write_str("the connection is closed"),
            Self::Failed(error) => write!(f, "the push failed: {error}"),
        }
    }
}

impl std::error::Error for PushError {}

/// What delivers a message to a connection by id, from anywhere: another
/// request, a queue worker. The HTTP host's own [`Connections`](super::Connections)
/// is one; [`ManagementApiPusher`](super::ManagementApiPusher) is the Lambda
/// host's, over API Gateway's Management API.
///
/// Delivery is at most once: a push to a connection that has gone is `Gone`,
/// never queued for its return.
pub trait Pusher: Send + Sync + 'static {
    /// Sends one text message, already validated and bounded.
    fn push<'a>(
        &'a self,
        connection_id: &'a str,
        text: String,
    ) -> Pin<Box<dyn Future<Output = Result<(), PushError>> + Send + 'a>>;

    /// Closes the connection.
    fn close<'a>(
        &'a self,
        connection_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), PushError>> + Send + 'a>>;
}
