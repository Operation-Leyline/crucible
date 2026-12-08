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
#[cfg(not(target_arch = "wasm32"))]
mod connect_seed;
mod connection;
#[cfg(not(target_arch = "wasm32"))]
mod connections;
#[cfg(all(any(feature = "http", feature = "lambda"), not(target_arch = "wasm32")))]
mod disconnect;
mod fault;
mod handshake;
mod management_api;
mod pusher;
mod route;
mod send;
mod send_error;
#[cfg(all(feature = "http", not(target_arch = "wasm32")))]
mod session;
#[cfg(all(any(feature = "http", feature = "lambda"), not(target_arch = "wasm32")))]
mod subprotocol;
#[cfg(any(feature = "lambda", target_arch = "wasm32"))]
mod unavailable_pusher;
#[cfg(all(feature = "http", not(target_arch = "wasm32")))]
pub(crate) mod upgrade;
#[cfg(all(feature = "lambda", not(target_arch = "wasm32")))]
pub(crate) mod websocket_event;

pub use api_gateway_authorizer::ApiGatewayAuthorizer;
pub use connection::Connection;
#[cfg(not(target_arch = "wasm32"))]
pub use connections::Connections;
pub use fault::Fault;
pub use handshake::{accept_connect, begin_connect};
pub use management_api::{ManagementApi, ManagementApiPusher};
pub use pusher::{PushError, Pusher};
pub use route::Route;
pub use send::send;
pub use send_error::SendError;
#[cfg(any(feature = "lambda", target_arch = "wasm32"))]
pub(crate) use unavailable_pusher::UnavailablePusher;

/// Whether a request is a channel handshake a host opened.
pub(crate) fn is_handshake(extensions: &http::Extensions) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    {
        extensions.get::<connect_seed::ConnectSeed>().is_some()
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = extensions;
        false
    }
}
