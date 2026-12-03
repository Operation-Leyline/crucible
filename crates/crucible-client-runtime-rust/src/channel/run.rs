//! The task behind a [`ChannelClient`](super::ChannelClient): serves one
//! connection, and when it ends reconnects with back-off.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde::de::DeserializeOwned;
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;

use super::dial::{Socket, dial, permanent};
use super::{ChannelConfig, ChannelEvent};
use crucible_wire::validate::Validate;

/// What the caller asks of the task.
pub(crate) enum Command {
    Send(String),
    Close,
}

enum End {
    /// The caller closed the client.
    Closed,
    /// The connection broke or the service closed it.
    Lost(String),
}

pub(crate) async fn run<S>(
    first: Socket,
    config: ChannelConfig,
    mut commands: mpsc::Receiver<Command>,
    events: mpsc::Sender<ChannelEvent<S>>,
    connected: watch::Sender<bool>,
) where
    S: DeserializeOwned + Validate + Send + 'static,
{
    let mut socket = first;
    loop {
        let _ = connected.send(true);
        let end = serve(&mut socket, &config, &mut commands, &events).await;
        let _ = connected.send(false);
        let reason = match end {
            End::Closed => {
                let _ = events.send(ChannelEvent::Closed(None)).await;
                return;
            }
            End::Lost(reason) => reason,
        };
        if events
            .send(ChannelEvent::Disconnected(reason))
            .await
            .is_err()
        {
            return;
        }
        let mut attempt = 0u32;
        socket = loop {
            attempt += 1;
            if config.backoff.max_attempts.is_some_and(|max| attempt > max) {
                let _ = events
                    .send(ChannelEvent::Closed(Some(
                        "out of reconnect attempts".into(),
                    )))
                    .await;
                return;
            }
            // A close while waiting ends the client, as one while connected.
            let wait = tokio::time::sleep(config.backoff.delay(attempt));
            tokio::pin!(wait);
            loop {
                tokio::select! {
                    () = &mut wait => break,
                    command = commands.recv() => match command {
                        Some(Command::Close) | None => {
                            let _ = events.send(ChannelEvent::Closed(None)).await;
                            return;
                        }
                        // Sends are refused while not connected; one that raced
                        // the disconnect is dropped: delivery is at most once.
                        Some(Command::Send(_)) => {}
                    },
                }
            }
            match dial(&config).await {
                Ok(socket) => break socket,
                Err(error) if permanent(&error) => {
                    let _ = events
                        .send(ChannelEvent::Closed(Some(error.to_string())))
                        .await;
                    return;
                }
                Err(_) => {}
            }
        };
        if events.send(ChannelEvent::Reconnected).await.is_err() {
            return;
        }
    }
}

async fn serve<S>(
    socket: &mut Socket,
    config: &ChannelConfig,
    commands: &mut mpsc::Receiver<Command>,
    events: &mpsc::Sender<ChannelEvent<S>>,
) -> End
where
    S: DeserializeOwned + Validate + Send + 'static,
{
    let mut keepalive = tokio::time::interval(config.keepalive.max(Duration::from_millis(10)));
    keepalive.tick().await;
    loop {
        tokio::select! {
            incoming = socket.next() => match incoming {
                None => return End::Lost("the connection closed".into()),
                Some(Err(error)) => return End::Lost(error.to_string()),
                Some(Ok(Message::Close(frame))) => {
                    return End::Lost(
                        frame.map_or_else(|| "closed by the service".to_owned(), |frame| {
                            format!("closed by the service ({}): {}", u16::from(frame.code), frame.reason)
                        }),
                    );
                }
                Some(Ok(Message::Text(text))) => {
                    let event = match crucible_wire::channel::decode::<S>(text.as_bytes()) {
                        Ok(message) => ChannelEvent::Message(message),
                        Err(error) => ChannelEvent::Invalid(error),
                    };
                    if events.send(event).await.is_err() {
                        return End::Closed;
                    }
                }
                Some(Ok(Message::Binary(_))) => {
                    let error = crucible_wire::channel::MessageError::Malformed(
                        "binary frames are not part of a channel".into(),
                    );
                    if events.send(ChannelEvent::Invalid(error)).await.is_err() {
                        return End::Closed;
                    }
                }
                Some(Ok(_)) => {}
            },
            command = commands.recv() => match command {
                None | Some(Command::Close) => {
                    let _ = socket.close(None).await;
                    return End::Closed;
                }
                Some(Command::Send(text)) => {
                    if let Err(error) = socket.send(Message::Text(text.into())).await {
                        return End::Lost(error.to_string());
                    }
                }
            },
            _ = keepalive.tick() => {
                if let Err(error) = socket.send(Message::Ping(Vec::new().into())).await {
                    return End::Lost(error.to_string());
                }
            }
        }
    }
}
