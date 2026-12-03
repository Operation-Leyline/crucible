use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use crucible_wire::channel::ChannelInfo;

use super::{Connection, Fault};

type Boxed<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;
type MessageHandler = Arc<dyn Fn(Connection, String) -> Boxed<Result<(), Fault>> + Send + Sync>;

/// A channel's type-erased handlers, registered beside the operations.
#[derive(Clone)]
pub struct Route {
    pub(crate) info: &'static ChannelInfo,
    pub(crate) message: MessageHandler,
    pub(crate) disconnect: Arc<dyn Fn(Connection) -> Boxed<()> + Send + Sync>,
}

impl Route {
    pub(crate) fn new<M, MF, D, DF>(info: &'static ChannelInfo, message: M, disconnect: D) -> Self
    where
        M: Fn(Connection, String) -> MF + Send + Sync + 'static,
        MF: Future<Output = Result<(), Fault>> + Send + 'static,
        D: Fn(Connection) -> DF + Send + Sync + 'static,
        DF: Future<Output = ()> + Send + 'static,
    {
        Self {
            info,
            message: Arc::new(move |connection, text| Box::pin(message(connection, text))),
            disconnect: Arc::new(move |connection| Box::pin(disconnect(connection))),
        }
    }

    pub fn info(&self) -> &'static ChannelInfo {
        self.info
    }
}
