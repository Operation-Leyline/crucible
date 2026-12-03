//! One open WebSocket on the HTTP host: reads its messages through the
//! channel's handlers, writes what pushers send it, and runs `on_disconnect`
//! once however it ends.

use axum::extract::ws::{CloseFrame, Message, WebSocket};
use futures_util::{FutureExt, SinkExt, StreamExt};

use super::connections::{Outbound, Outbox};
use super::disconnect::disconnect;
use super::{Connection, Fault, Route};

/// RFC 6455 close codes the host answers with.
const UNSUPPORTED_DATA: u16 = 1003;
const INVALID_PAYLOAD: u16 = 1007;
const TOO_BIG: u16 = 1009;
const INTERNAL_ERROR: u16 = 1011;

/// Owns what must run when a connection ends: set `ran` once the socket
/// task has started, or its drop (an upgrade that never completed) runs
/// `on_disconnect` itself, so a service's record of the connection does not leak.
pub(crate) struct Session {
    pub route: Route,
    pub connection: Connection,
    pub outbox: Option<Outbox>,
    ran: bool,
}

impl Session {
    pub fn new(route: Route, connection: Connection, outbox: Outbox) -> Self {
        Self {
            route,
            connection,
            outbox: Some(outbox),
            ran: false,
        }
    }

    pub async fn run(mut self, socket: WebSocket) {
        self.ran = true;
        let mut outbox = self.outbox.take().expect("outbox present until run");
        let connection = self.connection.clone();
        let (mut sink, mut stream) = socket.split();
        let reason = loop {
            tokio::select! {
                incoming = stream.next() => match incoming {
                    None | Some(Ok(Message::Close(_))) => break None,
                    Some(Err(error)) => {
                        let text = error.to_string();
                        break (text.contains("too long") || text.contains("limit exceeded"))
                            .then_some((TOO_BIG, "message too big"));
                    }
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                    Some(Ok(Message::Binary(_))) => break Some((UNSUPPORTED_DATA, "text messages only")),
                    Some(Ok(Message::Text(text))) => {
                        // The handler runs beside the outbox drain: a handler
                        // that pushes to its own connection (or one whose
                        // outbox other pushers filled) would otherwise wait
                        // for a slot only this task frees.
                        let work = handle(&self.route, &connection, text.as_str().to_owned());
                        tokio::pin!(work);
                        // A close or a failed write seen while the handler runs
                        // ends the session only after the handler finishes (or
                        // a grace period passes): dropping it midway would cut
                        // off a step such as its own bookkeeping after
                        // `connection.close()`, with no signal to the service.
                        let mut ending: Option<Option<(u16, &str)>> = None;
                        let result = loop {
                            tokio::select! {
                                result = &mut work => break Some(result),
                                outgoing = outbox.receiver.recv(), if ending.is_none() => match outgoing {
                                    Some(Outbound::Text(text)) => {
                                        if !write(&mut sink, text).await {
                                            ending = Some(None);
                                        }
                                    }
                                    Some(Outbound::Close) | None => {
                                        ending = Some(Some((1000, "closed by the service")));
                                    }
                                },
                                () = tokio::time::sleep(HANDLER_GRACE), if ending.is_some() => break None,
                            }
                        };
                        if let Some(reason) = ending {
                            // The close wins, but a handler that failed or ran
                            // out of grace on the way must still be visible.
                            match result {
                                None => tracing::error!(
                                    connection = connection.id(),
                                    "a channel message handler was cut off after the connection began closing"
                                ),
                                Some(Err(Fault::Handler(error))) => tracing::error!(
                                    connection = connection.id(),
                                    %error,
                                    "a channel message handler failed while the connection was closing"
                                ),
                                Some(Err(Fault::Message(error))) => tracing::debug!(
                                    connection = connection.id(),
                                    %error,
                                    "refused a channel message while the connection was closing"
                                ),
                                Some(Ok(())) => {}
                            }
                            break reason;
                        }
                        let Some(result) = result else { break None };
                        match result {
                            Ok(()) => {}
                            Err(Fault::Message(error)) => {
                                tracing::debug!(connection = connection.id(), %error, "refused a channel message");
                                break Some(match error {
                                    crucible_wire::channel::MessageError::TooLarge { .. } => (TOO_BIG, "message too big"),
                                    _ => (INVALID_PAYLOAD, "invalid message"),
                                });
                            }
                            Err(Fault::Handler(error)) => {
                                tracing::error!(connection = connection.id(), %error, "a channel message handler failed");
                                break Some((INTERNAL_ERROR, "internal error"));
                            }
                        }
                    }
                },
                outgoing = outbox.receiver.recv() => match outgoing {
                    Some(Outbound::Text(text)) => {
                        if !write(&mut sink, text).await {
                            break None;
                        }
                    }
                    Some(Outbound::Close) | None => break Some((1000, "closed by the service")),
                },
            }
        };
        if let Some((code, reason)) = reason {
            let _ = tokio::time::timeout(
                WRITE_TIMEOUT,
                sink.send(Message::Close(Some(CloseFrame {
                    code,
                    reason: reason.into(),
                }))),
            )
            .await;
        }
        let _ = tokio::time::timeout(WRITE_TIMEOUT, sink.close()).await;
        // Forget the socket before the handler runs, so a push it makes to
        // this connection is `Gone`, as it will be from anywhere.
        drop(outbox);
        disconnect(&self.route, &connection).await;
    }
}

/// How long a handler may keep running once its connection is closing.
const HANDLER_GRACE: std::time::Duration = std::time::Duration::from_secs(10);

/// How long one write to a client may take: a client that stops reading is
/// dropped instead of holding its session and its pushers forever.
const WRITE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Writes one text message; false when the socket failed or stalled.
async fn write<S>(sink: &mut S, text: String) -> bool
where
    S: futures_util::Sink<Message> + Unpin,
{
    matches!(
        tokio::time::timeout(WRITE_TIMEOUT, sink.send(Message::Text(text.into()))).await,
        Ok(Ok(()))
    )
}

impl Drop for Session {
    fn drop(&mut self) {
        if self.ran {
            return;
        }
        // The upgrade never completed. `Handle::try_current` is `Err` only
        // when no runtime is left to run it.
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let route = self.route.clone();
            let connection = self.connection.clone();
            runtime.spawn(async move { disconnect(&route, &connection).await });
        }
    }
}

async fn handle(route: &Route, connection: &Connection, text: String) -> Result<(), Fault> {
    let work = (route.message)(connection.clone(), text);
    match connection
        .context()
        .clone()
        .scope(std::panic::AssertUnwindSafe(work).catch_unwind())
        .await
    {
        Ok(result) => result,
        Err(_) => Err(Fault::Handler(crate::Error::internal(
            "a channel message handler panicked",
        ))),
    }
}
