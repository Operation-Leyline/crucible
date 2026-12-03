//! A typed client for a WebSocket channel (docs/channels.md): connect with
//! credentials, a stream of validated server messages, a sender of validated
//! client messages, reconnection with back-off, and keepalive pings under the
//! idle timeout of an API Gateway in front of the service.

mod backoff;
mod channel_client;
mod channel_config;
mod channel_error;
mod channel_event;
mod dial;
mod run;

pub use backoff::Backoff;
pub use channel_client::{ChannelClient, ChannelSender};
pub use channel_config::ChannelConfig;
pub use channel_error::ChannelError;
pub use channel_event::ChannelEvent;
