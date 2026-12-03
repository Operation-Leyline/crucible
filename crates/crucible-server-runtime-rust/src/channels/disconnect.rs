use futures_util::FutureExt;

use super::{Connection, Route};

/// Runs the service's `on_disconnect` for `connection`, in its context.
pub(crate) async fn disconnect(route: &Route, connection: &Connection) {
    let work = (route.disconnect)(connection.clone());
    let finished = connection
        .context()
        .clone()
        .scope(std::panic::AssertUnwindSafe(work).catch_unwind())
        .await;
    if finished.is_err() {
        tracing::error!(connection = connection.id(), "on_disconnect panicked");
    }
}
