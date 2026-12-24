use std::time::Duration;

use http::{HeaderMap, HeaderName, HeaderValue};

use super::{Backoff, ChannelError};
use crate::{Config, Token};

/// Where and how a channel client connects.
#[derive(Clone)]
pub struct ChannelConfig {
    pub(crate) url: String,
    pub(crate) token: Option<Token>,
    pub(crate) allow_plaintext_credentials: bool,
    pub(crate) headers: HeaderMap,
    pub(crate) keepalive: Duration,
    pub(crate) backoff: Backoff,
    pub(crate) connect_timeout: Duration,
}

/// Under API Gateway's 10 minute idle timeout.
const KEEPALIVE: Duration = Duration::from_secs(4 * 60);

impl ChannelConfig {
    /// A channel at `path` of the service `config` names, with its
    /// credentials and headers: `http` becomes `ws` and `https` becomes `wss`.
    pub fn new(config: &Config, path: &str) -> Result<Self, ChannelError> {
        let endpoint = config.endpoint.as_str();
        let url = if let Some(rest) = endpoint.strip_prefix("https://") {
            format!("wss://{rest}{path}")
        } else if let Some(rest) = endpoint.strip_prefix("http://") {
            format!("ws://{rest}{path}")
        } else if endpoint.starts_with("ws://") || endpoint.starts_with("wss://") {
            format!("{endpoint}{path}")
        } else {
            return Err(ChannelError::Invalid(format!(
                "endpoint {endpoint:?} is not an http(s) or ws(s) address"
            )));
        };
        Ok(Self {
            url,
            token: config.token.clone(),
            allow_plaintext_credentials: config.allow_plaintext_credentials,
            headers: config.headers.clone(),
            keepalive: KEEPALIVE,
            backoff: Backoff::default(),
            connect_timeout: Duration::from_secs(30),
        })
    }

    /// How often the client pings to keep the connection under the idle
    /// timeout of whatever sits in front of the service. Defaults to 4 minutes.
    pub fn keepalive(mut self, interval: Duration) -> Self {
        self.keepalive = interval;
        self
    }

    pub fn backoff(mut self, backoff: Backoff) -> Self {
        self.backoff = backoff;
        self
    }

    pub fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    /// A header sent with every handshake.
    pub fn header(mut self, name: HeaderName, value: HeaderValue) -> Self {
        self.headers.insert(name, value);
        self
    }

    /// The bearer credentials, asked for again on every (re)connect so a
    /// refreshed token is picked up.
    pub fn token(mut self, token: Token) -> Self {
        self.token = Some(token);
        self
    }

    /// Generated clients of a channel that takes no bearer token: the
    /// service's token stays off it.
    #[doc(hidden)]
    pub fn without_token(mut self) -> Self {
        self.token = None;
        self
    }
}
