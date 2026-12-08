//! Where a request's id and deadline come from: the service's own source,
//! then the host (a Lambda invocation, or an HTTP event's request context),
//! then a fresh id.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{HeaderValue, Request};
use crucible_server_runtime_rust::raw_before_fn;
use crucible_server_runtime_rust::{Crucible, DEADLINE_RESERVE, RequestMeta};
use serde_json::json;
use weather_service::MemoryCities;

type Seen = Arc<Mutex<Vec<(String, Option<Instant>)>>>;

/// The weather service with a middleware recording each request's id and
/// deadline as the context holds them.
fn recording(
    source: Option<crucible_server_runtime_rust::service::RequestIdSource>,
) -> (Crucible, Seen) {
    let seen: Seen = Arc::default();
    let record = seen.clone();
    let mut builder = weather_service::builder(Arc::new(MemoryCities::default()));
    if let Some(source) = source {
        builder = builder.request_id(source);
    }
    let service = builder
        .middleware(raw_before_fn(move |job| {
            let context = job.context();
            record
                .lock()
                .unwrap()
                .push((context.request_id().to_owned(), context.deadline()));
            Ok(())
        }))
        .build()
        .unwrap();
    (service, seen)
}

fn http_event(request_id: &str) -> String {
    json!({
        "version": "2.0",
        "routeKey": "$default",
        "rawPath": "/ping",
        "rawQueryString": "",
        "headers": {},
        "requestContext": {
            "accountId": "123456789012",
            "apiId": "api",
            "domainName": "example.test",
            "domainPrefix": "example",
            "http": { "method": "GET", "path": "/ping", "protocol": "HTTP/1.1", "sourceIp": "192.0.2.1", "userAgent": "test" },
            "requestId": request_id,
            "routeKey": "$default",
            "stage": "$default",
            "time": "04/Oct/2026:12:00:00 +0000",
            "timeEpoch": 1790000000000_i64
        },
        "isBase64Encoded": false
    })
    .to_string()
}

fn meta(id: &str, deadline: Instant) -> RequestMeta {
    RequestMeta {
        request_id: Some(HeaderValue::from_str(id).unwrap()),
        deadline: Some(deadline),
    }
}

#[tokio::test]
async fn an_http_event_keeps_its_own_request_id_and_takes_the_invocation_deadline() {
    // The context holds the deadline the framework enforces: the
    // invocation's, less the reserve its answer needs.
    let (service, seen) = recording(None);
    let deadline = Instant::now() + Duration::from_secs(5);
    let answer = crucible_server_runtime_rust::host::lambda_event_json_with(
        &service,
        &http_event("event-id-1"),
        meta("invocation-1", deadline),
    )
    .await
    .unwrap();
    let answer: serde_json::Value = serde_json::from_str(answer.get()).unwrap();
    assert_eq!(answer["headers"]["x-request-id"], "event-id-1", "{answer}");
    assert_eq!(
        *seen.lock().unwrap(),
        [("event-id-1".to_owned(), Some(deadline - DEADLINE_RESERVE))]
    );
}

#[tokio::test]
async fn a_direct_invoke_takes_the_invocation_id_and_deadline() {
    let (service, seen) = recording(None);
    let deadline = Instant::now() + Duration::from_secs(5);
    let event = json!({ "operation": "Ping", "input": {} }).to_string();
    crucible_server_runtime_rust::host::lambda_event_json_with(
        &service,
        &event,
        meta("invocation-2", deadline),
    )
    .await
    .unwrap();
    assert_eq!(
        *seen.lock().unwrap(),
        [("invocation-2".to_owned(), Some(deadline - DEADLINE_RESERVE))]
    );
}

fn edge_id(parts: &axum::http::request::Parts) -> Option<HeaderValue> {
    parts.headers.get("x-edge-id").cloned()
}

#[tokio::test]
async fn the_services_own_source_comes_first_and_bad_ids_are_replaced() {
    let (service, seen) = recording(Some(edge_id));
    let request = |id: &str| {
        Request::get("/ping")
            .header("x-edge-id", id)
            .body(Body::empty())
            .unwrap()
    };
    let response = service.handle(request("edge-1")).await;
    assert_eq!(response.headers()["x-request-id"], "edge-1");

    let response = service.handle(request(&"x".repeat(129))).await;
    let replaced = response.headers()["x-request-id"].to_str().unwrap();
    assert_eq!(replaced.len(), 36, "a fresh UUID instead of an overlong id");

    let seen = seen.lock().unwrap();
    assert_eq!(
        seen[0],
        ("edge-1".to_owned(), None),
        "no deadline over plain HTTP"
    );
}

#[tokio::test]
async fn an_id_that_is_not_text_is_replaced() {
    let (service, seen) = recording(Some(edge_id));
    let request = Request::get("/ping")
        .header("x-edge-id", HeaderValue::from_bytes(b"id-\xff").unwrap())
        .body(Body::empty())
        .unwrap();
    let response = service.handle(request).await;
    let id = response.headers()["x-request-id"]
        .to_str()
        .unwrap()
        .to_owned();
    assert_eq!(id.len(), 36, "a fresh UUID");
    assert_eq!(seen.lock().unwrap()[0].0, id, "logs and the header agree");
}

#[tokio::test]
async fn request_id_generator_sits_between_source_and_uuid_fallback() {
    let generated = weather_service::builder(Arc::new(MemoryCities::default()))
        .request_id_generator(|| "gen-1".to_owned())
        .build()
        .unwrap();
    let response = generated
        .handle(Request::get("/ping").body(Body::empty()).unwrap())
        .await;
    assert_eq!(response.headers()["x-request-id"], "gen-1");

    let with_source = weather_service::builder(Arc::new(MemoryCities::default()))
        .request_id(edge_id)
        .request_id_generator(|| "gen-1".to_owned())
        .build()
        .unwrap();
    let response = with_source
        .handle(
            Request::get("/ping")
                .header("x-edge-id", "edge-1")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(response.headers()["x-request-id"], "edge-1");

    for bad in ["x".repeat(129), "bad\n".to_owned(), String::new()] {
        let service = weather_service::builder(Arc::new(MemoryCities::default()))
            .request_id_generator(move || bad.clone())
            .build()
            .unwrap();
        let response = service
            .handle(Request::get("/ping").body(Body::empty()).unwrap())
            .await;
        let id = response.headers()["x-request-id"].to_str().unwrap();
        assert_eq!(id.len(), 36, "invalid generated id falls back to UUID");
    }
}
