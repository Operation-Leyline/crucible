use std::collections::BTreeMap;
use std::sync::Mutex;

use crucible_auth::Principal;
use crucible_server_runtime_rust::{Error, FrameworkError, Result};

use super::bindings::runner_service::{
    Notice, PingOperation, RunnerChannelConnection, RunnerChannelHandler, RunnerEvent,
    RunnerRequest,
};

/// The service's own record of its connections, as a real one keeps in a
/// table: the host holds none between invocations.
#[derive(Default)]
pub struct Hub {
    /// Open connections: id to the principal's subject.
    pub open: Mutex<BTreeMap<String, String>>,
    /// What happened, in order.
    pub log: Mutex<Vec<String>>,
}

impl Hub {
    pub fn log(&self) -> Vec<String> {
        self.log.lock().expect("log").clone()
    }

    pub fn open_ids(&self) -> Vec<String> {
        self.open.lock().expect("open").keys().cloned().collect()
    }

    fn note(&self, line: String) {
        self.log.lock().expect("log").push(line);
    }
}

impl PingOperation for Hub {
    async fn ping(&self) -> Result<()> {
        Ok(())
    }
}

impl RunnerChannelHandler for Hub {
    async fn on_connect(&self, connection: &RunnerChannelConnection) -> Result<()> {
        let subject = connection
            .context()
            .attribute::<Principal>()
            .map(|principal| principal.subject)
            .unwrap_or_default();
        // The service refuses a connect after authentication accepted it.
        if subject == "runner-banned" {
            self.note(format!("refused {subject}"));
            return Err(FrameworkError::Forbidden.into());
        }
        self.note(format!("connect {subject}"));
        self.open
            .lock()
            .expect("open")
            .insert(connection.id().to_owned(), subject.clone());
        // A push from `on_connect` runs before the socket opens: it queues
        // for it rather than reading the connection as gone.
        if subject == "runner-welcome" {
            let welcome = RunnerEvent::Notice(Notice {
                text: "welcome".to_owned(),
            });
            match connection.send(&welcome).await {
                Ok(()) => self.note("welcome sent".to_owned()),
                Err(error) => self.note(format!("welcome failed {error}")),
            }
        }
        Ok(())
    }

    async fn on_message(
        &self,
        connection: &RunnerChannelConnection,
        message: RunnerRequest,
    ) -> Result<()> {
        let reply = match message {
            RunnerRequest::Hello(hello) => RunnerEvent::Notice(Notice {
                text: format!("hello {}", hello.name),
            }),
            RunnerRequest::Keepalive(text) if text == "boom" => {
                return Err(Error::internal("the handler failed"));
            }
            // The service closes the connection itself, then finishes its own
            // bookkeeping: the host must not cut the handler off meanwhile.
            RunnerRequest::Keepalive(text) if text == "close-me" => {
                connection
                    .close()
                    .await
                    .map_err(|error| Error::internal(error.to_string()))?;
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                self.note("after close".to_owned());
                return Ok(());
            }
            // An outgoing message that breaks the model is refused before it is sent.
            RunnerRequest::Keepalive(text) if text == "invalid-reply" => {
                RunnerEvent::Offer(String::new())
            }
            RunnerRequest::Keepalive(text) => RunnerEvent::Offer(text),
        };
        self.note("message".to_owned());
        connection
            .send(&reply)
            .await
            .map_err(|error| Error::internal(error.to_string()))
    }

    async fn on_disconnect(&self, connection: &RunnerChannelConnection) {
        self.open.lock().expect("open").remove(connection.id());
        self.note("disconnect".to_owned());
    }
}
