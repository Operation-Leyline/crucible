use std::sync::atomic::AtomicBool;
#[cfg(any(feature = "http", feature = "lambda"))]
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};

use super::{Connection, Pusher};

/// What a host puts in a handshake request's extensions: the connection's id
/// and pusher going in, and, coming out, whether the handler accepted it.
#[derive(Clone)]
pub(crate) struct ConnectSeed {
    pub id: Arc<str>,
    pub pusher: Arc<dyn Pusher>,
    pub connection: Arc<OnceLock<Connection>>,
    pub accepted: Arc<AtomicBool>,
}

#[cfg(any(feature = "http", feature = "lambda"))]
impl ConnectSeed {
    pub fn new(id: impl Into<Arc<str>>, pusher: Arc<dyn Pusher>) -> Self {
        Self {
            id: id.into(),
            pusher,
            connection: Arc::new(OnceLock::new()),
            accepted: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn accepted(&self) -> bool {
        self.accepted.load(Ordering::Acquire)
    }
}
