//! What a generated connect operation calls around the service's
//! `on_connect`.

use std::sync::atomic::Ordering;

use crate::context::Context;
use crate::error::{Error, Result};

use super::Connection;
use super::connect_seed::ConnectSeed;

/// The connection a handshake is opening, for the handler to see. Fails when
/// the request did not come from a channel host: the hidden connect
/// operation has no other caller.
pub fn begin_connect() -> Result<Connection> {
    let context = Context::current();
    let seed = context
        .request
        .extensions
        .get::<ConnectSeed>()
        .ok_or_else(|| Error::internal("a channel connect did not come from a channel host"))?;
    let connection = Connection::new(seed.id.clone(), context.clone(), seed.pusher.clone());
    let _ = seed.connection.set(connection.clone());
    Ok(connection)
}

/// Marks the handshake accepted: the host then upgrades the connection.
/// Called after `on_connect` succeeds, so a refused connect never opens.
pub fn accept_connect() {
    if let Some(seed) = Context::current().request.extensions.get::<ConnectSeed>() {
        seed.accepted.store(true, Ordering::Release);
    }
}
