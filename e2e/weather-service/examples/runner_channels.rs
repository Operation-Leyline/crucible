//! The real runner service with loopback-only controls for a push from
//! outside a connection and observation of its connect/disconnect handlers.

use std::sync::Arc;

use axum::Json;
use axum::extract::Path;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::serve::ListenerExt;
use crucible_server_runtime_rust::channels::SendError;
use weather_service::runner::{self, Hub, RunnerChannelSender, RunnerEvent};

#[tokio::main]
async fn main() {
    let hub = Arc::new(Hub::default());
    let service = runner::service(hub.clone());
    let sender = Arc::new(RunnerChannelSender::new(service.pusher()));
    let app = service
        .into_router()
        .route(
            "/test/connections",
            get({
                let hub = hub.clone();
                move || async move { Json(hub.open_ids()) }
            }),
        )
        .route("/test/log", get(move || async move { Json(hub.log()) }))
        .route(
            "/test/push/{id}",
            post(move |Path(id): Path<String>| async move {
                match sender
                    .send(&id, &RunnerEvent::Offer("outside".into()))
                    .await
                {
                    Ok(()) => StatusCode::NO_CONTENT,
                    Err(SendError::Closed) => StatusCode::GONE,
                    Err(_) => StatusCode::INTERNAL_SERVER_ERROR,
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    println!("listening on {}", listener.local_addr().unwrap());
    // `axum::serve` leaves Nagle's algorithm on: send each message at once.
    let listener = listener.tap_io(|stream| _ = stream.set_nodelay(true));
    axum::serve(listener, app).await.unwrap();
}
