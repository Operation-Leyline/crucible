//! The runner channel on the Lambda host: API Gateway WebSocket events
//! (`CONNECT`, `MESSAGE`, `DISCONNECT`) reach the same handlers as the HTTP
//! host, and the typed sender pushes through the Management API
//! (`PostToConnection`, `DeleteConnection`), treating `GoneException` as a
//! closed connection.

use std::collections::BTreeSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use crucible_server_runtime_rust::Crucible;
use crucible_server_runtime_rust::channels::{
    ManagementApi, ManagementApiPusher, PushError, SendError,
};
use crucible_server_runtime_rust::host::lambda_event;
use serde_json::{Value, json};
use weather_service::runner::{self, Hub, RunnerChannelSender, RunnerEvent};

/// API Gateway's Management API, recorded: what was posted to whom, which
/// connections were deleted, and which ids answer `GoneException`.
#[derive(Default)]
struct RecordedApi {
    posted: Mutex<Vec<(String, String)>>,
    deleted: Mutex<Vec<String>>,
    gone: Mutex<BTreeSet<String>>,
}

struct Shared(Arc<RecordedApi>);

impl ManagementApi for Shared {
    fn post_to_connection<'a>(
        &'a self,
        connection_id: &'a str,
        data: Vec<u8>,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<(), PushError>> + Send + 'a>> {
        Box::pin(async move {
            if self.0.gone.lock().unwrap().contains(connection_id) {
                return Err(PushError::Gone);
            }
            self.0.posted.lock().unwrap().push((
                connection_id.to_owned(),
                String::from_utf8(data).expect("a text message"),
            ));
            Ok(())
        })
    }

    fn delete_connection<'a>(
        &'a self,
        connection_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<(), PushError>> + Send + 'a>> {
        Box::pin(async move {
            self.0
                .deleted
                .lock()
                .unwrap()
                .push(connection_id.to_owned());
            Ok(())
        })
    }
}

struct Harness {
    service: Crucible,
    hub: Arc<Hub>,
    api: Arc<RecordedApi>,
}

fn harness() -> Harness {
    let hub = Arc::new(Hub::default());
    let api = Arc::new(RecordedApi::default());
    let service = runner::builder(hub.clone())
        .channel_pusher(Arc::new(ManagementApiPusher(Shared(api.clone()))))
        .build()
        .unwrap();
    Harness { service, hub, api }
}

fn context(event_type: &str, connection: &str) -> Value {
    json!({
        "eventType": event_type,
        "routeKey": match event_type {
            "CONNECT" => "$connect",
            "DISCONNECT" => "$disconnect",
            _ => "$default",
        },
        "connectionId": connection,
        "requestId": "request-1",
        "domainName": "abc.execute-api.us-east-1.amazonaws.com",
        "stage": "prod",
    })
}

async fn connect(harness: &Harness, connection: &str, authorization: Option<&str>) -> Value {
    let mut event = json!({
        "requestContext": context("CONNECT", connection),
        "isBase64Encoded": false,
    });
    if let Some(authorization) = authorization {
        event["headers"] = json!({ "Authorization": authorization });
    }
    lambda_event(&harness.service, event).await.unwrap()
}

async fn message(harness: &Harness, connection: &str, body: &str) -> Value {
    let event = json!({
        "requestContext": context("MESSAGE", connection),
        "body": body,
        "isBase64Encoded": false,
    });
    lambda_event(&harness.service, event).await.unwrap()
}

async fn disconnect(harness: &Harness, connection: &str) -> Value {
    let event = json!({ "requestContext": context("DISCONNECT", connection) });
    lambda_event(&harness.service, event).await.unwrap()
}

#[tokio::test]
async fn connect_message_push_and_disconnect_reach_the_handlers() {
    let harness = harness();
    let answer = connect(&harness, "abc=", Some("Bearer runner-token")).await;
    assert_eq!(answer["statusCode"], 200);
    assert_eq!(harness.hub.open_ids(), ["abc="]);
    assert_eq!(harness.hub.log(), ["connect runner-7"]);

    // A message is validated, handled, and answered through the Management API.
    let answer = message(&harness, "abc=", r#"{"hello":{"name":"runner-7"}}"#).await;
    assert_eq!(answer["statusCode"], 200);
    assert_eq!(
        *harness.api.posted.lock().unwrap(),
        [(
            "abc=".to_owned(),
            r#"{"notice":{"text":"hello runner-7"}}"#.to_owned()
        )]
    );

    // From outside any handler: the typed sender, by connection id.
    let sender = RunnerChannelSender::new(harness.service.pusher());
    sender
        .send("abc=", &RunnerEvent::Offer("job-1".into()))
        .await
        .unwrap();
    assert_eq!(
        harness.api.posted.lock().unwrap().last().unwrap().1,
        r#"{"offer":"job-1"}"#
    );

    // A closed connection (GoneException) is `Closed`, not a failure.
    harness.api.gone.lock().unwrap().insert("abc=".into());
    assert!(matches!(
        sender
            .send("abc=", &RunnerEvent::Cancel("job-1".into()))
            .await,
        Err(SendError::Closed)
    ));

    let answer = disconnect(&harness, "abc=").await;
    assert_eq!(answer["statusCode"], 200);
    assert!(harness.hub.open_ids().is_empty());
    assert_eq!(harness.hub.log().last().unwrap(), "disconnect");
}

#[tokio::test]
async fn a_refused_connect_never_opens() {
    let harness = harness();
    // Authentication: no credential, and one the service does not know.
    for authorization in [None, Some("Bearer unknown")] {
        let answer = connect(&harness, "refused=", authorization).await;
        assert_eq!(answer["statusCode"], 401, "{authorization:?}");
    }
    // Permissions: authenticated, without `runner:connect`.
    let answer = connect(&harness, "refused=", Some("Bearer stranger-token")).await;
    assert_eq!(answer["statusCode"], 403);
    // The handler itself refuses a connect the pipeline accepted.
    let answer = connect(&harness, "refused=", Some("Bearer banned-token")).await;
    assert_eq!(answer["statusCode"], 403);
    // No handler ran before the pipeline accepted, and none left a record.
    assert_eq!(harness.hub.log(), ["refused runner-banned"]);
    assert!(harness.hub.open_ids().is_empty());
}

#[tokio::test]
async fn invalid_oversize_and_binary_messages_close_the_connection() {
    let harness = harness();
    connect(&harness, "abc=", Some("Bearer runner-token")).await;

    // Not the union, not valid JSON, and a payload that breaks the model.
    for body in [r#"{"unknown":1}"#, "not json", r#"{"hello":{"name":""}}"#] {
        let answer = message(&harness, "abc=", body).await;
        assert_eq!(answer["statusCode"], 400, "{body}");
    }
    // Over 128 KB.
    let big = json!({ "keepalive": "x".repeat(131_072) }).to_string();
    assert_eq!(message(&harness, "abc=", &big).await["statusCode"], 413);
    // Binary frames arrive base64 encoded.
    let binary = json!({
        "requestContext": context("MESSAGE", "abc="),
        "body": "AAEC",
        "isBase64Encoded": true,
    });
    let answer = lambda_event(&harness.service, binary).await.unwrap();
    assert_eq!(answer["statusCode"], 415);

    // Each refusal closes the connection through DeleteConnection, and the
    // handler saw none of them.
    assert_eq!(harness.api.deleted.lock().unwrap().len(), 5);
    assert!(harness.api.posted.lock().unwrap().is_empty());
}

#[tokio::test]
async fn handler_failures_and_invalid_replies_answer_500() {
    let harness = harness();
    connect(&harness, "abc=", Some("Bearer runner-token")).await;
    for text in ["boom", "invalid-reply"] {
        let body = json!({ "keepalive": text }).to_string();
        assert_eq!(message(&harness, "abc=", &body).await["statusCode"], 500);
    }
    // The invalid reply never reached the Management API.
    assert!(harness.api.posted.lock().unwrap().is_empty());
}

#[tokio::test]
async fn unknown_events_and_http_requests_are_not_confused() {
    let harness = harness();
    let event = json!({ "requestContext": context("PING", "abc=") });
    let answer = lambda_event(&harness.service, event).await.unwrap();
    assert_eq!(answer["statusCode"], 400);
    // An ordinary API Gateway HTTP event still reaches the operations.
    let http = json!({
        "version": "2.0",
        "routeKey": "GET /ping",
        "rawPath": "/ping",
        "rawQueryString": "",
        "headers": {},
        "requestContext": {
            "http": {"method": "GET", "path": "/ping", "protocol": "HTTP/1.1", "sourceIp": "1.1.1.1", "userAgent": "t"},
            "requestId": "r", "stage": "$default", "domainName": "x", "time": "", "timeEpoch": 0, "accountId": "1", "apiId": "a",
        },
        "isBase64Encoded": false,
    });
    let answer = lambda_event(&harness.service, http).await.unwrap();
    assert_eq!(answer["statusCode"], 200);
}

#[tokio::test]
async fn browser_subprotocol_authenticates_and_echoes_only_the_public_protocol() {
    let harness = harness();
    let mut event = json!({
        "requestContext": context("CONNECT", "browser"),
        "headers": { "Sec-WebSocket-Protocol": "crucible.json.v1" },
    });
    let answer = lambda_event(&harness.service, event.clone()).await.unwrap();
    assert_eq!(answer["statusCode"], 401);
    assert!(answer.get("headers").is_none());
    assert!(harness.hub.log().is_empty());

    event["multiValueHeaders"] = json!({
        "sec-websocket-protocol": ["crucible.json.v1", "crucible.bearer.cnVubmVyLXRva2Vu"],
    });
    let answer = lambda_event(&harness.service, event.clone()).await.unwrap();
    assert_eq!(answer["statusCode"], 200);
    assert_eq!(
        answer["headers"],
        json!({ "Sec-WebSocket-Protocol": "crucible.json.v1" })
    );
    assert_eq!(harness.hub.open_ids(), ["browser"]);

    event["headers"]["Authorization"] = json!("Bearer runner-token");
    let answer = lambda_event(&harness.service, event).await.unwrap();
    assert_eq!(answer["statusCode"], 400);
    assert!(answer.get("headers").is_none());
    assert_eq!(harness.hub.log(), ["connect runner-7"]);
}
