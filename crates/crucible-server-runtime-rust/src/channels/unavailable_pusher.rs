use std::future::Future;
use std::pin::Pin;

use super::{PushError, Pusher};

/// The pusher of a Lambda service that configured none: a push fails
/// loudly rather than disappearing.
pub(crate) struct UnavailablePusher;

impl Pusher for UnavailablePusher {
    fn push<'a>(
        &'a self,
        _: &'a str,
        _: String,
    ) -> Pin<Box<dyn Future<Output = Result<(), PushError>> + Send + 'a>> {
        Box::pin(async { Err(unavailable()) })
    }

    fn close<'a>(
        &'a self,
        _: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), PushError>> + Send + 'a>> {
        Box::pin(async { Err(unavailable()) })
    }
}

fn unavailable() -> PushError {
    PushError::Failed(
        "this host holds no sockets: give the builder `channel_pusher(ManagementApiPusher(..))`"
            .into(),
    )
}
