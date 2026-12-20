use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::body::{Body, BodyDataStream, to_bytes};
use axum::http::{Request, Response, StatusCode};
use crucible_server_runtime_rust::{Builder, Context, Crucible, Error, EventStream, Result};
use futures_util::{StreamExt, poll, stream};
use serde_json::{Value, json};

include!(concat!(env!("OUT_DIR"), "/versioned_stream.rs"));
use streams::versions::v2::{LegacyBusy, LegacyInput, LegacyItem};
use streams::{Detail, Event, NewFailure, ProbeItem, ProbeOperation, WatchInput, WatchOperation};

#[derive(Default)]
struct Handler {
    pulls: Arc<AtomicUsize>,
    producer_drops: Arc<AtomicUsize>,
    hook_drops: Arc<AtomicUsize>,
}

struct CountDrop(Arc<AtomicUsize>);

impl Drop for CountDrop {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

impl WatchOperation for Handler {
    async fn watch(&self, input: WatchInput) -> Result<EventStream<Event>> {
        let error = || {
            NewFailure {
                detail: "busy".into(),
            }
            .into()
        };
        if input.choice == "opening" {
            return Err(error());
        }
        let events = [
            Ok(Event::Update(Detail {
                message: match input.choice.as_str() {
                    "wait" => 0,
                    "invalid" => -1,
                    _ => 7,
                },
            })),
            Ok(Event::Extended("new tag".into())),
        ];
        let late = (input.choice == "late").then(|| Err(error()));
        let source = stream::iter(events.into_iter().chain(late));
        let pulls = self.pulls.clone();
        let drop = CountDrop(self.producer_drops.clone());
        Ok(EventStream::from_try_stream(source.map(move |item| {
            let _keep = &drop;
            assert!(Context::current().api_version().is_some());
            pulls.fetch_add(1, Ordering::SeqCst);
            item
        })))
    }
}

impl ProbeOperation for Handler {
    async fn probe(&self) -> Result<EventStream<ProbeItem>> {
        Ok(EventStream::from_try_stream(stream::iter([Ok(
            ProbeItem {
                value: "available".into(),
            },
        )])))
    }
}

impl streams::versions::v2::Migration for Handler {
    async fn legacy(&self, input: LegacyInput) -> Result<EventStream<LegacyItem>> {
        let error = || {
            LegacyBusy {
                summary: "legacy busy".into(),
            }
            .into()
        };
        if input.failure.as_deref() == Some("opening") {
            return Err(error());
        }
        let item = Ok(LegacyItem {
            value: "kept".into(),
        });
        let late = (input.failure.as_deref() == Some("late")).then(|| Err(error()));
        Ok(EventStream::from_try_stream(stream::iter(
            std::iter::once(item).chain(late),
        )))
    }

    async fn downgrade_detail_message(&self, message: i32) -> Result<String> {
        assert_ne!(
            Context::current().api_version(),
            Some(streams::versions::V3)
        );
        if message == 0 {
            let _drop = CountDrop(self.hook_drops.clone());
            return std::future::pending().await;
        }
        if message < 0 {
            return Ok("x".repeat(41));
        }
        Ok(message.to_string())
    }
}

fn builder(handler: Arc<Handler>) -> Builder {
    Crucible::builder(streams::operations(handler)).defaults()
}

async fn open(service: &Crucible, version: &str, uri: &str, mode: Option<&str>) -> Response<Body> {
    let mut request = Request::builder()
        .uri(uri)
        .header("crucible-version", version);
    let body = if let Some(mode) = mode {
        request = request
            .method("POST")
            .header("content-type", "application/json");
        let member = if version == "v1" { "mode" } else { "choice" };
        Body::from(json!({ member: mode }).to_string())
    } else {
        Body::empty()
    };
    service.handle(request.body(body).unwrap()).await
}

async fn next(body: &mut BodyDataStream, kind: &str) -> Value {
    let frame = tokio::time::timeout(Duration::from_secs(5), body.next())
        .await
        .expect("frame arrives")
        .expect("stream has another frame")
        .expect("frame encoded");
    let text = std::str::from_utf8(&frame).unwrap();
    let json = text
        .strip_prefix(&format!("event: {kind}\ndata: "))
        .and_then(|data| data.strip_suffix("\n\n"))
        .unwrap_or_else(|| panic!("expected {kind}, got {text}"));
    serde_json::from_str(json).unwrap()
}

#[tokio::test]
async fn requests_use_the_release_wire_shapes_and_pull_one_item_at_a_time() {
    let handler = Arc::new(Handler::default());
    let service = builder(handler.clone()).build().unwrap();
    for (index, (release, first, second)) in [
        (
            "v1",
            json!({"notice":{"message":"7"}}),
            json!({"ready":"new tag"}),
        ),
        (
            "v2",
            json!({"update":{"message":"7"}}),
            json!({"ready":"new tag"}),
        ),
        (
            "v3",
            json!({"update":{"message":7}}),
            json!({"extended":"new tag"}),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let response = open(&service, release, "/watch", Some("success")).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["crucible-version"], release);
        assert_eq!(response.headers()["crucible-stream"], "1");
        assert_eq!(handler.pulls.load(Ordering::SeqCst), 2 * index);
        let mut body = response.into_body().into_data_stream();
        assert_eq!(next(&mut body, "message").await, first);
        assert_eq!(handler.pulls.load(Ordering::SeqCst), 2 * index + 1);
        assert_eq!(next(&mut body, "message").await, second);
        assert_eq!(next(&mut body, "crucible.complete").await, json!({}));
        assert!(body.next().await.is_none());
    }

    let response = open(&service, "v1", "/probe", None).await;
    let mut body = response.into_body().into_data_stream();
    assert_eq!(
        next(&mut body, "message").await,
        json!({"value":"available"})
    );
    assert_eq!(next(&mut body, "crucible.complete").await, json!({}));
    let response = open(&service, "v1", "/legacy", None).await;
    let mut body = response.into_body().into_data_stream();
    assert_eq!(next(&mut body, "message").await, json!({"value":"kept"}));
    assert_eq!(next(&mut body, "crucible.complete").await, json!({}));
    let removed = open(&service, "v3", "/legacy", None).await;
    assert!(removed.status().is_client_error());
}

#[tokio::test]
async fn a_legacy_stream_downgrades_its_own_release_errors() {
    let service = builder(Arc::new(Handler::default())).build().unwrap();
    for (release, status, code, field) in [
        ("v1", 409, "OldFailure", "message"),
        ("v2", 429, "LegacyBusy", "summary"),
    ] {
        let response = open(&service, release, "/legacy?failure=opening", None).await;
        assert_eq!(response.status(), status);
        assert_eq!(response.headers()["x-crucible-error"], code);
        let body = to_bytes(response.into_body(), 1024).await.unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body[field], "legacy busy");

        let response = open(&service, release, "/legacy?failure=late", None).await;
        assert_eq!(response.status(), StatusCode::OK);
        let mut body = response.into_body().into_data_stream();
        assert_eq!(next(&mut body, "message").await, json!({"value":"kept"}));
        assert_eq!(
            next(&mut body, "crucible.error").await,
            json!({"type":code, "status":status, "error":{field:"legacy busy"}}),
        );
        assert!(body.next().await.is_none());
    }
}

#[tokio::test]
async fn opening_and_terminal_errors_cross_every_migration() {
    let translator = crucible_server_runtime_rust::ExceptionTranslator::new()
        .translate::<NewFailure>(|_| Error::internal("a declared error must not be translated"));
    let service = builder(Arc::new(Handler::default()))
        .exception_translator(translator)
        .build()
        .unwrap();
    for (version, status, code, field) in [
        ("v1", 409, "OldFailure", "message"),
        ("v2", 429, "MidFailure", "summary"),
        ("v3", 503, "NewFailure", "detail"),
    ] {
        let response = open(&service, version, "/watch", Some("opening")).await;
        assert_eq!(response.status(), status);
        assert_eq!(response.headers()["x-crucible-error"], code);
        let body = to_bytes(response.into_body(), 1024).await.unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body[field], "busy");

        let response = open(&service, version, "/watch", Some("late")).await;
        assert_eq!(response.status(), StatusCode::OK);
        let mut body = response.into_body().into_data_stream();
        next(&mut body, "message").await;
        next(&mut body, "message").await;
        assert_eq!(
            next(&mut body, "crucible.error").await,
            json!({"type":code, "status":status, "error":{field:"busy"}}),
        );
        assert!(body.next().await.is_none());
    }
}

#[tokio::test]
async fn cancellation_drops_the_producer_and_the_pending_migration_hook() {
    let handler = Arc::new(Handler::default());
    let service = builder(handler.clone()).build().unwrap();
    drop(open(&service, "v1", "/watch", Some("wait")).await);
    assert_eq!(handler.pulls.load(Ordering::SeqCst), 0);
    assert_eq!(handler.producer_drops.load(Ordering::SeqCst), 1);

    let response = open(&service, "v1", "/watch", Some("wait")).await;
    let mut body = response.into_body().into_data_stream();
    assert!(poll!(body.next()).is_pending());
    assert_eq!(handler.pulls.load(Ordering::SeqCst), 1);
    assert_eq!(handler.hook_drops.load(Ordering::SeqCst), 0);
    drop(body);
    assert_eq!(handler.producer_drops.load(Ordering::SeqCst), 2);
    assert_eq!(handler.hook_drops.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn an_invalid_downgraded_item_is_never_disclosed() {
    let handler = Arc::new(Handler::default());
    let service = builder(handler.clone()).build().unwrap();
    let response = open(&service, "v1", "/watch", Some("invalid")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.into_body().into_data_stream();
    let error = next(&mut body, "crucible.error").await;
    assert_eq!(error["status"], 500);
    assert!(body.next().await.is_none());
    assert_eq!(handler.pulls.load(Ordering::SeqCst), 1);
    assert_eq!(handler.producer_drops.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn the_total_deadline_stops_a_pending_migration_hook() {
    let handler = Arc::new(Handler::default());
    let service = builder(handler.clone())
        .request_timeout(Duration::from_secs(1))
        .build()
        .unwrap();
    let response = open(&service, "v1", "/watch", Some("wait")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.into_body().into_data_stream();
    assert!(poll!(body.next()).is_pending());
    tokio::time::advance(Duration::from_secs(2)).await;
    let error = next(&mut body, "crucible.error").await;
    assert_eq!(error["status"], 500);
    assert!(body.next().await.is_none());
    assert_eq!(handler.hook_drops.load(Ordering::SeqCst), 1);
    assert_eq!(handler.producer_drops.load(Ordering::SeqCst), 1);
}

#[test]
fn public_streams_compile_with_mcp_but_are_not_tools() {
    assert!(streams::SERVICE.mcp_tools.unwrap().is_empty());
}

#[test]
fn mcp_rejects_streaming_operations() {
    let err = builder(Arc::new(Handler::default()))
        .mcp(crucible_server_runtime_rust::mcp::McpConfig::new().allow_operations(["Watch"]))
        .build()
        .err()
        .unwrap();
    assert!(err.to_string().contains("Watch"), "{err}");
}
