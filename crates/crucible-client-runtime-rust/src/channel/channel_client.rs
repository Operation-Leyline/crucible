use std::marker::PhantomData;

use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use super::dial::dial;
use super::run::{Command, run};
use super::{ChannelConfig, ChannelError, ChannelEvent};
use crucible_wire::validate::Validate;

/// How many messages wait for the socket, in either direction.
const BUFFER: usize = 64;

/// A connection to a channel: typed messages in (`recv`), typed messages out
/// (`send`), kept open for as long as the client lives.
///
/// The first connect either opens or fails with the service's refusal. After
/// that the client reconnects with back-off on its own, whatever ended the
/// connection (API Gateway ends one at 10 minutes idle and two hours), and
/// says so with [`ChannelEvent::Disconnected`] and [`ChannelEvent::Reconnected`].
/// Delivery is at most once: nothing is replayed across connections, and a
/// `send` while reconnecting is refused rather than queued.
pub struct ChannelClient<C, S> {
    sender: ChannelSender<C>,
    events: mpsc::Receiver<ChannelEvent<S>>,
    task: JoinHandle<()>,
}

/// A cloneable handle that sends client messages: hand it to the tasks that
/// talk while another reads the stream.
pub struct ChannelSender<C> {
    commands: mpsc::Sender<Command>,
    connected: watch::Receiver<bool>,
    message: PhantomData<fn(C)>,
}

impl<C> Clone for ChannelSender<C> {
    fn clone(&self) -> Self {
        Self {
            commands: self.commands.clone(),
            connected: self.connected.clone(),
            message: PhantomData,
        }
    }
}

impl<C: Serialize + Validate> ChannelSender<C> {
    /// Validates `message` against the model and sends it.
    pub async fn send(&self, message: &C) -> Result<(), ChannelError> {
        let text = crucible_wire::channel::encode(message)?;
        if self.commands.is_closed() {
            return Err(ChannelError::Closed);
        }
        if !*self.connected.borrow() {
            return Err(ChannelError::NotConnected);
        }
        self.commands
            .send(Command::Send(text))
            .await
            .map_err(|_| ChannelError::Closed)
    }

    /// Whether a connection is open now.
    pub fn is_connected(&self) -> bool {
        *self.connected.borrow()
    }

    /// Closes the client; its stream ends with [`ChannelEvent::Closed`].
    pub async fn close(&self) {
        let _ = self.commands.send(Command::Close).await;
    }
}

impl<C, S> ChannelClient<C, S>
where
    C: Serialize + Validate,
    S: DeserializeOwned + Validate + Send + 'static,
{
    /// Connects, sending the credentials the configuration holds.
    pub async fn connect(config: ChannelConfig) -> Result<Self, ChannelError> {
        // `Config::new` installs the TLS provider; a channel built from a
        // bare URL needs it too.
        let _ = rustls::crypto::ring::default_provider().install_default();
        let socket = dial(&config).await?;
        let (commands, command_rx) = mpsc::channel(BUFFER);
        let (events_tx, events) = mpsc::channel(BUFFER);
        let (connected_tx, connected) = watch::channel(true);
        let task = tokio::spawn(run(socket, config, command_rx, events_tx, connected_tx));
        Ok(Self {
            sender: ChannelSender {
                commands,
                connected,
                message: PhantomData,
            },
            events,
            task,
        })
    }

    /// The next event; `None` after [`ChannelEvent::Closed`].
    pub async fn recv(&mut self) -> Option<ChannelEvent<S>> {
        self.events.recv().await
    }

    /// The next message, skipping the connection's own events.
    pub async fn recv_message(&mut self) -> Option<S> {
        loop {
            match self.events.recv().await? {
                ChannelEvent::Message(message) => return Some(message),
                ChannelEvent::Closed(_) => return None,
                _ => {}
            }
        }
    }

    pub fn sender(&self) -> ChannelSender<C> {
        self.sender.clone()
    }

    pub async fn send(&self, message: &C) -> Result<(), ChannelError> {
        self.sender.send(message).await
    }

    pub fn is_connected(&self) -> bool {
        self.sender.is_connected()
    }

    /// Closes the connection and stops reconnecting.
    pub async fn close(&self) {
        self.sender.close().await;
    }
}

impl<C, S> Drop for ChannelClient<C, S> {
    fn drop(&mut self) {
        self.task.abort();
    }
}
