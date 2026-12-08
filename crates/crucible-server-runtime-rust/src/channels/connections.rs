use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc;

use super::{PushError, Pusher};

/// What the socket task writes next.
pub(crate) enum Outbound {
    #[cfg_attr(not(feature = "http"), allow(dead_code))]
    Text(String),
    Close,
}

/// How many pushes a connection holds while its socket drains. A full
/// outbox makes the pusher wait five seconds and then fail, so a stalled
/// client cannot hold its pushers for good, and nothing grows without bound.
#[cfg(feature = "http")]
const OUTBOX: usize = 64;

/// How long a push waits for a slot in a full outbox.
const PUSH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// The sockets one HTTP host holds open, by connection id: where
/// [`Pusher::push`] finds the connection a handler or another request names.
/// It is memory of this process only, so a service that runs several
/// instances routes pushes to the instance holding the socket itself.
#[derive(Default)]
pub struct Connections {
    open: Mutex<HashMap<Arc<str>, mpsc::Sender<Outbound>>>,
}

impl Connections {
    pub fn new() -> Self {
        Self::default()
    }

    /// How many sockets are open.
    pub fn len(&self) -> usize {
        self.open.lock().expect("connections lock").len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn contains(&self, connection_id: &str) -> bool {
        self.open
            .lock()
            .expect("connections lock")
            .contains_key(connection_id)
    }

    #[cfg(feature = "http")]
    pub(crate) fn register(self: &Arc<Self>, id: Arc<str>) -> Outbox {
        let (sender, receiver) = mpsc::channel(OUTBOX);
        self.open
            .lock()
            .expect("connections lock")
            .insert(id.clone(), sender);
        Outbox {
            connections: self.clone(),
            id,
            receiver,
        }
    }

    fn sender(&self, id: &str) -> Option<mpsc::Sender<Outbound>> {
        self.open.lock().expect("connections lock").get(id).cloned()
    }
}

impl Pusher for Connections {
    fn push<'a>(
        &'a self,
        connection_id: &'a str,
        text: String,
    ) -> Pin<Box<dyn Future<Output = Result<(), PushError>> + Send + 'a>> {
        Box::pin(async move {
            let sender = self.sender(connection_id).ok_or(PushError::Gone)?;
            // A full outbox means the socket is not draining (a stalled
            // client): fail the push rather than hold the pusher for good.
            match tokio::time::timeout(PUSH_TIMEOUT, sender.send(Outbound::Text(text))).await {
                Ok(Ok(())) => Ok(()),
                Ok(Err(_)) => Err(PushError::Gone),
                Err(_) => Err(PushError::Failed("the connection's outbox is full".into())),
            }
        })
    }

    fn close<'a>(
        &'a self,
        connection_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), PushError>> + Send + 'a>> {
        Box::pin(async move {
            let sender = self.sender(connection_id).ok_or(PushError::Gone)?;
            match tokio::time::timeout(PUSH_TIMEOUT, sender.send(Outbound::Close)).await {
                Ok(Ok(())) => Ok(()),
                Ok(Err(_)) => Err(PushError::Gone),
                Err(_) => Err(PushError::Failed("the connection's outbox is full".into())),
            }
        })
    }
}

/// A registered connection's outgoing side. Dropping it forgets the
/// connection, so a socket that ends any way leaves nothing behind.
#[cfg(feature = "http")]
pub(crate) struct Outbox {
    connections: Arc<Connections>,
    id: Arc<str>,
    pub receiver: mpsc::Receiver<Outbound>,
}

#[cfg(feature = "http")]
impl Drop for Outbox {
    fn drop(&mut self) {
        self.connections
            .open
            .lock()
            .expect("connections lock")
            .remove(&self.id);
    }
}
