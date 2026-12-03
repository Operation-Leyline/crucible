//! The HTTP host's handshake: the connect operation runs through the whole
//! pipeline first, and only an accepted connect becomes a WebSocket.

use axum::body::Body;
use axum::extract::FromRequestParts;
use axum::extract::ws::WebSocketUpgrade;
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse, Response};

use crucible_wire::channel::MAX_MESSAGE_BYTES;

use super::connect_seed::ConnectSeed;
use super::session::Session;
use super::{Connection, Route};
use crate::service::Crucible;

pub(crate) async fn serve(service: &Crucible, route: &Route, request: Request<Body>) -> Response {
    let (mut parts, body) = request.into_parts();
    // Not a WebSocket handshake: refused before any handler or authenticator runs.
    let upgrade = match WebSocketUpgrade::from_request_parts(&mut parts, &()).await {
        Ok(upgrade) => upgrade,
        Err(rejection) => return rejection.into_response(),
    };
    // Axum retains every offered protocol from the original request, even
    // when the protocol and credential arrived on separate header lines.
    let upgrade = match super::subprotocol::negotiate(&mut parts.headers) {
        Ok(true) => upgrade.protocols([super::subprotocol::PROTOCOL]),
        Ok(false) => upgrade,
        Err(()) => return (StatusCode::BAD_REQUEST, "invalid channel subprotocol").into_response(),
    };
    let id = uuid::Uuid::new_v4().to_string();
    let connections = service.connections().clone();
    let seed = ConnectSeed::new(id.as_str(), connections.clone());
    parts.extensions.insert(seed.clone());
    // Registered before the pipeline runs, so a push to the id (a welcome
    // from `on_connect`, or another task that learned the id there) queues
    // for the socket instead of reading `Gone` and dropping a live connection.
    // Dropping the outbox on a refusal forgets the id again.
    let outbox = connections.register(seed.id.clone());
    let response = service
        .handle_pipeline(Request::from_parts(parts, body))
        .await;
    let connection: Option<Connection> = seed.connection.get().cloned();
    let (true, true, Some(connection)) =
        (seed.accepted(), response.status().is_success(), connection)
    else {
        // Refused (or failed) before the handler accepted: the pipeline's
        // own answer, and nothing opened. A handler that did accept ran
        // `on_connect`, so the failure after it still ends in `on_disconnect`.
        if let (true, Some(connection)) = (seed.accepted(), seed.connection.get()) {
            super::disconnect::disconnect(route, connection).await;
        }
        return response;
    };
    let session = Session::new(route.clone(), connection, outbox);
    let mut upgraded = upgrade
        .max_message_size(MAX_MESSAGE_BYTES)
        .max_frame_size(MAX_MESSAGE_BYTES)
        .on_upgrade(move |socket| session.run(socket));
    if let Some(request_id) = response.headers().get("x-request-id").cloned() {
        upgraded.headers_mut().insert("x-request-id", request_id);
    }
    upgraded
}
