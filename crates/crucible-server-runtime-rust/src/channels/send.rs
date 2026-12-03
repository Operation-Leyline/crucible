use crucible_wire::validate::Validate;
use serde::Serialize;

use super::{Pusher, SendError};

/// Validates `message` against the model, bounds it, and pushes it to
/// `connection_id`: what a generated typed sender does.
pub async fn send<T: Serialize + Validate>(
    pusher: &dyn Pusher,
    connection_id: &str,
    message: &T,
) -> Result<(), SendError> {
    let text = crucible_wire::channel::encode(message)?;
    pusher.push(connection_id, text).await?;
    Ok(())
}
