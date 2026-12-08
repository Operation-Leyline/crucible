use std::future::Future;
use std::sync::Arc;

use crucible_wire::channel::ChannelInfo;

use crate::maybe_send::BoxFuture;
use crate::{MaybeSend, MaybeSendSync};

use super::{Connection, Fault};

type Boxed<T> = BoxFuture<'static, T>;
#[cfg(not(target_arch = "wasm32"))]
type MessageHandler = Arc<dyn Fn(Connection, String) -> Boxed<Result<(), Fault>> + Send + Sync>;
#[cfg(target_arch = "wasm32")]
type MessageHandler = Arc<dyn Fn(Connection, String) -> Boxed<Result<(), Fault>>>;

#[cfg(not(target_arch = "wasm32"))]
type DisconnectHandler = Arc<dyn Fn(Connection) -> Boxed<()> + Send + Sync>;
#[cfg(target_arch = "wasm32")]
type DisconnectHandler = Arc<dyn Fn(Connection) -> Boxed<()>>;

/// A channel's type-erased handlers, registered beside the operations.
#[derive(Clone)]
pub struct Route {
    pub(crate) info: &'static ChannelInfo,
    #[cfg_attr(
        any(target_arch = "wasm32", not(any(feature = "http", feature = "lambda"))),
        allow(dead_code)
    )]
    pub(crate) message: MessageHandler,
    #[cfg_attr(
        any(target_arch = "wasm32", not(any(feature = "http", feature = "lambda"))),
        allow(dead_code)
    )]
    pub(crate) disconnect: DisconnectHandler,
}

impl Route {
    pub(crate) fn new<M, MF, D, DF>(info: &'static ChannelInfo, message: M, disconnect: D) -> Self
    where
        M: Fn(Connection, String) -> MF + MaybeSendSync + 'static,
        MF: Future<Output = Result<(), Fault>> + MaybeSend + 'static,
        D: Fn(Connection) -> DF + MaybeSendSync + 'static,
        DF: Future<Output = ()> + MaybeSend + 'static,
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
