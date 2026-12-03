//! API Gateway WebSocket events on the Lambda host: `$connect` runs the
//! handshake through the pipeline, `$default` hands one message to
//! `on_message`, `$disconnect` runs `on_disconnect`. The host keeps nothing
//! between invocations; the service owns its connection records.

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Body;
use axum::http::header::SEC_WEBSOCKET_PROTOCOL;
use axum::http::{HeaderName, HeaderValue, Request};
use serde::Deserialize;
use serde_json::{Value, json};

use crucible_wire::channel::{MAX_MESSAGE_BYTES, MessageError};

use super::connect_seed::ConnectSeed;
use super::{ApiGatewayAuthorizer, Connection, Fault, Route};
use crate::context::{Context, RequestMeta};
use crate::service::Crucible;

#[derive(Deserialize)]
struct Event {
    #[serde(rename = "requestContext")]
    context: EventContext,
    #[serde(default)]
    headers: Option<HashMap<String, String>>,
    #[serde(rename = "multiValueHeaders", default)]
    multi_value_headers: Option<HashMap<String, Vec<String>>>,
    #[serde(rename = "queryStringParameters", default)]
    query: Option<HashMap<String, String>>,
    #[serde(default)]
    body: Option<String>,
    #[serde(rename = "isBase64Encoded", default)]
    base64: bool,
}

#[derive(Deserialize)]
struct EventContext {
    #[serde(rename = "eventType")]
    event_type: String,
    #[serde(rename = "connectionId")]
    connection_id: String,
    #[serde(rename = "requestId", default)]
    request_id: Option<String>,
    #[serde(default)]
    authorizer: Option<Value>,
}

/// Whether `requestContext` is an API Gateway WebSocket event's: the cheap
/// test the Lambda host runs before parsing it.
pub(crate) fn is_websocket_context(raw: &str) -> bool {
    raw.contains("\"connectionId\"") && raw.contains("\"eventType\"")
}

/// The proxy answer API Gateway reads: a `$connect` answer other than 2xx
/// refuses the connection with that status.
fn answer(status: u16, body: impl Into<String>) -> Value {
    json!({ "statusCode": status, "body": body.into() })
}

pub(crate) async fn handle(
    service: &Crucible,
    channel: Option<&str>,
    payload: &str,
    meta: RequestMeta,
) -> Value {
    let event: Event = match serde_json::from_str(payload) {
        Ok(event) => event,
        Err(error) => {
            tracing::error!(%error, "unreadable API Gateway WebSocket event");
            return answer(400, format!("unreadable WebSocket event: {error}"));
        }
    };
    let Some(route) = service.channel_named(channel) else {
        tracing::error!(
            "the service has no single channel to serve: name one with CRUCIBLE_CHANNEL"
        );
        return answer(500, "no channel selected");
    };
    match event.context.event_type.as_str() {
        "CONNECT" => connect(service, route, event, meta).await,
        "MESSAGE" => message(service, route, event, meta).await,
        "DISCONNECT" => disconnect(service, route, event, meta).await,
        other => {
            tracing::error!(
                event_type = other,
                connection = event.context.connection_id,
                "unsupported API Gateway WebSocket event type"
            );
            answer(400, format!("unsupported event type {other}"))
        }
    }
}

async fn connect(service: &Crucible, route: &Route, event: Event, meta: RequestMeta) -> Value {
    let mut uri = route.info.path.to_owned();
    if let Some(query) = event.query.as_ref().filter(|query| !query.is_empty()) {
        let mut pairs: Vec<_> = query.iter().collect();
        pairs.sort();
        uri.push('?');
        uri.push_str(
            &url::form_urlencoded::Serializer::new(String::new())
                .extend_pairs(pairs)
                .finish(),
        );
    }
    let mut request = Request::get(uri).body(Body::empty()).unwrap_or_default();
    let headers: Vec<(String, String)> = match (&event.headers, &event.multi_value_headers) {
        (Some(single), _) => single.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        (None, Some(multi)) => multi
            .iter()
            .filter_map(|(k, v)| Some((k.clone(), v.first()?.clone())))
            .collect(),
        (None, None) => Vec::new(),
    };
    for (name, value) in headers {
        if let (Ok(name), Ok(value)) = (
            HeaderName::try_from(name.as_str()),
            HeaderValue::from_str(&value),
        ) {
            request.headers_mut().append(name, value);
        }
    }
    // API Gateway can supply both header maps. The single-value map may
    // contain just one of the client's subprotocol offers.
    if let Some(multi) = &event.multi_value_headers {
        let offers: Vec<_> = multi
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case(SEC_WEBSOCKET_PROTOCOL.as_str()))
            .flat_map(|(_, values)| values)
            .collect();
        if !offers.is_empty() {
            request.headers_mut().remove(SEC_WEBSOCKET_PROTOCOL);
            for offer in offers {
                let Ok(value) = HeaderValue::from_str(offer) else {
                    return answer(400, "invalid channel subprotocol");
                };
                request.headers_mut().append(SEC_WEBSOCKET_PROTOCOL, value);
            }
        }
    }
    #[cfg(feature = "lambda")]
    let protocol = match super::subprotocol::negotiate(request.headers_mut()) {
        Ok(protocol) => protocol,
        Err(()) => return answer(400, "invalid channel subprotocol"),
    };
    let mut meta = meta;
    if meta.request_id.is_none() {
        meta.request_id = event
            .context
            .request_id
            .as_deref()
            .and_then(|id| HeaderValue::from_str(id).ok());
    }
    request.extensions_mut().insert(meta);
    let seed = ConnectSeed::new(
        event.context.connection_id.as_str(),
        service.lambda_pusher(),
    );
    request.extensions_mut().insert(seed.clone());
    let response = service.handle_pipeline(request).await;
    let status = response.status();
    if seed.accepted() && status.is_success() {
        #[cfg(feature = "lambda")]
        if protocol {
            return json!({
                "statusCode": 200, "body": "",
                "headers": { "Sec-WebSocket-Protocol": super::subprotocol::PROTOCOL }
            });
        }
        return answer(200, "");
    }
    if seed.accepted() {
        // `on_connect` ran and something after it failed: undo its record.
        if let Some(connection) = seed.connection.get() {
            super::disconnect::disconnect(route, connection).await;
        }
    }
    let status = if status.is_success() {
        500
    } else {
        status.as_u16()
    };
    let mut answered = answer(status, "");
    if let Ok(body) = axum::body::to_bytes(response.into_body(), 64 * 1024).await {
        answered["body"] = Value::String(String::from_utf8_lossy(&body).into_owned());
    }
    answered
}

/// A connection for an event that is not the handshake: a context of its
/// own, since nothing survives between invocations.
fn connection_for(
    service: &Crucible,
    event: &Event,
    meta: &RequestMeta,
    route: &Route,
) -> Connection {
    let request_id = meta
        .request_id
        .clone()
        .or_else(|| {
            event
                .context
                .request_id
                .as_deref()
                .and_then(|id| HeaderValue::from_str(id).ok())
        })
        .unwrap_or_else(|| HeaderValue::from_static("websocket-event"));
    let (parts, ()) = Request::get(route.info.path)
        .body(())
        .expect("a GET to a channel path is a valid request")
        .into_parts();
    let context = Arc::new(Context::new(request_id, None, parts));
    if let Some(deadline) = meta.deadline {
        context.set_deadline(deadline);
    }
    if let Some(authorizer) = &event.context.authorizer {
        context.set_attribute(ApiGatewayAuthorizer(authorizer.clone()));
    }
    Connection::new(
        event.context.connection_id.as_str(),
        context,
        service.lambda_pusher(),
    )
}

async fn message(service: &Crucible, route: &Route, event: Event, meta: RequestMeta) -> Value {
    let connection = connection_for(service, &event, &meta, route);
    let refuse = |status: u16, reason: &str| {
        let connection = connection.clone();
        let reason = reason.to_owned();
        async move {
            // Refused messages end the connection, as on the HTTP host.
            if let Err(error) = connection.close().await {
                // The caller sees the refusal either way; the open socket is
                // the failure an operator has to be able to find.
                tracing::error!(
                    connection = connection.id(),
                    %error,
                    "could not close a channel connection after refusing its message"
                );
            }
            answer(status, reason)
        }
    };
    let Some(text) = event.body.clone() else {
        return refuse(400, "a message has a body").await;
    };
    if event.base64 {
        return refuse(415, "text messages only").await;
    }
    if text.len() > MAX_MESSAGE_BYTES {
        return refuse(413, "message too big").await;
    }
    let work = (route.message)(connection.clone(), text);
    let outcome = connection
        .context()
        .clone()
        .scope(futures_util::FutureExt::catch_unwind(
            std::panic::AssertUnwindSafe(work),
        ))
        .await;
    match outcome {
        Ok(Ok(())) => answer(200, ""),
        Ok(Err(Fault::Message(MessageError::TooLarge { .. }))) => {
            refuse(413, "message too big").await
        }
        Ok(Err(Fault::Message(error))) => {
            tracing::debug!(connection = connection.id(), %error, "refused a channel message");
            refuse(400, "invalid message").await
        }
        Ok(Err(Fault::Handler(error))) => {
            tracing::error!(connection = connection.id(), %error, "a channel message handler failed");
            answer(500, "internal error")
        }
        Err(_) => {
            tracing::error!(
                connection = connection.id(),
                "a channel message handler panicked"
            );
            answer(500, "internal error")
        }
    }
}

async fn disconnect(service: &Crucible, route: &Route, event: Event, meta: RequestMeta) -> Value {
    let connection = connection_for(service, &event, &meta, route);
    super::disconnect::disconnect(route, &connection).await;
    answer(200, "")
}
