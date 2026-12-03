//! Channels: WebSocket connections that carry typed JSON messages both ways
//! (docs/channels.md). The generated code supplies a trait with
//! `on_connect`, `on_message` and `on_disconnect`, a typed sender and a hidden
//! connect operation; this module is what hosts them.
//!
//! - The `http` host upgrades a GET on the channel's path to a WebSocket
//!   only after the connect operation has passed through the whole pipeline
//!   (authentication, permissions, middleware) and `on_connect` accepted.
//! - The `lambda` host maps API Gateway WebSocket events (`CONNECT`,
//!   `MESSAGE`, `DISCONNECT`) onto the same handlers.
//!
//! Delivery is at most once, with no replay or ordering across connections.

mod api_gateway_authorizer;
mod connect_seed;
mod connection;
mod connections;
mod disconnect;
mod fault;
mod handshake;
mod management_api;
mod pusher;
mod route;
mod send;
mod send_error;
#[cfg(feature = "http")]
mod session;
#[cfg(any(feature = "http", feature = "lambda"))]
mod subprotocol;
mod unavailable_pusher;
#[cfg(feature = "http")]
pub(crate) mod upgrade;
pub(crate) mod websocket_event;

pub use api_gateway_authorizer::ApiGatewayAuthorizer;
pub use connection::Connection;
pub use connections::Connections;
pub use fault::Fault;
pub use handshake::{accept_connect, begin_connect};
pub use management_api::{ManagementApi, ManagementApiPusher};
pub use pusher::{PushError, Pusher};
pub use route::Route;
pub use send::send;
pub use send_error::SendError;
pub(crate) use unavailable_pusher::UnavailablePusher;

/// Whether a request is a channel handshake a host opened.
pub(crate) fn is_handshake(extensions: &axum::http::Extensions) -> bool {
    extensions.get::<connect_seed::ConnectSeed>().is_some()
}
