//! The runner channel end to end over a real loopback WebSocket: the
//! generated typed client against the `http` host serving the generated
//! server. Connect runs authentication, permissions and middleware once;
//! messages are validated both ways; the service pushes from outside the
//! connection; a refused connect never opens.

mod client {
    include!(concat!(env!("OUT_DIR"), "/runner_channel_client.rs"));
}

use std::sync::Arc;
use std::time::Duration;

use client::{Hello, RunnerChannelClient, RunnerEvent, RunnerRequest};
use crucible_client_runtime_rust::channel::{Backoff, ChannelError, ChannelEvent};
use crucible_client_runtime_rust::{Config, Token};
use crucible_server_runtime_rust::Crucible;
use futures_util::{SinkExt, StreamExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::Message;
use weather_service::runner::{self, Hub, RunnerChannelSender, RunnerEvent as ServerEvent};

struct Server {
    address: std::net::SocketAddr,
    hub: Arc<Hub>,
    service: Crucible,
    _stop: oneshot::Sender<()>,
}

async fn serve() -> Server {
    let hub = Arc::new(Hub::default());
    let service = runner::service(hub.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, stopped) = oneshot::channel();
    tokio::spawn(crucible_server_runtime_rust::host::http_on_until(
        service.clone(),
        listener,
        async move {
            let _ = stopped.await;
        },
    ));
    Server {
        address,
        hub,
        service,
        _stop: stop,
    }
}

impl Server {
    fn config(&self, token: Option<&str>) -> Config {
        let config = Config::new(format!("http://{}", self.address));
        match token {
            Some(token) => config.token(Token::fixed(token)),
            None => config,
        }
    }

    async fn connect(&self, token: &str) -> RunnerChannelClient {
        RunnerChannelClient::connect(&self.config(Some(token)))
            .await
            .unwrap()
    }

    async fn raw(
        &self,
        token: &str,
    ) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>
    {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let mut request = format!("ws://{}/runner/socket", self.address)
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert("authorization", format!("Bearer {token}").parse().unwrap());
        tokio_tungstenite::connect_async(request).await.unwrap().0
    }
}

/// Polls `condition` for up to five seconds.
async fn eventually(condition: impl Fn() -> bool) {
    for _ in 0..500 {
        if condition() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the condition never held");
}

fn hello(name: &str) -> RunnerRequest {
    RunnerRequest::Hello(Hello {
        name: name.to_owned(),
    })
}

async fn closed_with(
    socket: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> u16 {
    loop {
        match socket.next().await {
            Some(Ok(Message::Close(Some(frame)))) => return u16::from(frame.code),
            Some(Ok(_)) => {}
            other => panic!("expected a close frame, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn messages_flow_both_ways_and_the_service_pushes_from_outside() {
    let server = serve().await;
    let mut runner = server.connect("runner-token").await;
    runner.send(&hello("runner-7")).await.unwrap();
    match runner.recv_message().await.unwrap() {
        RunnerEvent::Notice(notice) => assert_eq!(notice.text, "hello runner-7"),
        other => panic!("{other:?}"),
    }
    runner
        .send(&RunnerRequest::Keepalive("ping".into()))
        .await
        .unwrap();
    assert!(matches!(
        runner.recv_message().await.unwrap(),
        RunnerEvent::Offer(text) if text == "ping"
    ));

    // The service reaches the connection by id, from outside any handler.
    eventually(|| server.hub.open_ids().len() == 1).await;
    let id = server.hub.open_ids().remove(0);
    let sender = RunnerChannelSender::new(server.service.pusher());
    sender
        .send(&id, &ServerEvent::Offer("job-1".into()))
        .await
        .unwrap();
    assert!(matches!(
        runner.recv_message().await.unwrap(),
        RunnerEvent::Offer(text) if text == "job-1"
    ));
    assert_eq!(server.hub.log()[0], "connect runner-7");
}

#[tokio::test]
async fn a_refused_connect_never_opens() {
    let server = serve().await;
    for (token, status) in [
        (None, 401),
        (Some("unknown-token"), 401),
        // Authenticated, but without `runner:connect`.
        (Some("stranger-token"), 403),
        // Accepted by the pipeline, refused by `on_connect`.
        (Some("banned-token"), 403),
    ] {
        let error = RunnerChannelClient::connect(&server.config(token))
            .await
            .err()
            .unwrap_or_else(|| panic!("{token:?} connected"));
        assert!(
            matches!(error, ChannelError::Refused { status: got, .. } if got == status),
            "{token:?}: {error}"
        );
    }
    // Only `on_connect`'s own refusal ever reached a handler.
    assert_eq!(server.hub.log(), ["refused runner-banned"]);
    assert!(server.hub.open_ids().is_empty());
    assert!(server.service.connections().is_empty());
}

#[tokio::test]
async fn a_plain_request_to_the_channel_path_runs_nothing() {
    let server = serve().await;
    // reqwest builds a TLS connector even for this plain HTTP request.
    let _ = rustls::crypto::ring::default_provider().install_default();
    // Valid credentials, so the only refusal left is the upgrade check itself.
    let response = reqwest::Client::new()
        .get(format!("http://{}/runner/socket", server.address))
        .bearer_auth("runner-token")
        .send()
        .await
        .unwrap();
    assert!(response.status().is_client_error());
    assert_ne!(response.status(), 401);
    assert!(server.hub.log().is_empty());
}

#[tokio::test]
async fn the_client_validates_what_it_sends() {
    let server = serve().await;
    let runner = server.connect("runner-token").await;
    let error = runner.send(&hello("")).await.unwrap_err();
    assert!(matches!(error, ChannelError::Message(_)), "{error}");
    let oversize = RunnerRequest::Keepalive("x".repeat(131_072));
    let error = runner.send(&oversize).await.unwrap_err();
    assert!(matches!(error, ChannelError::Message(_)), "{error}");
    assert!(server.hub.log().len() == 1, "{:?}", server.hub.log());
}

#[tokio::test]
async fn the_server_closes_on_invalid_oversize_and_binary_messages() {
    let server = serve().await;
    for (message, code) in [
        (Message::text(r#"{"hello":{"name":""}}"#), 1007),
        (Message::text("not json"), 1007),
        (Message::text(r#"{"unknown":1}"#), 1007),
        (Message::binary(vec![0u8, 1, 2]), 1003),
        (
            Message::text(format!(r#"{{"keepalive":"{}"}}"#, "x".repeat(131_072))),
            1009,
        ),
    ] {
        let mut socket = server.raw("runner-token").await;
        socket.send(message).await.unwrap();
        assert_eq!(closed_with(&mut socket).await, code);
    }
    // No refused message reached `on_message`.
    assert!(!server.hub.log().iter().any(|line| line == "message"));
    eventually(|| server.hub.open_ids().is_empty()).await;
}

#[tokio::test]
async fn a_failing_handler_or_invalid_reply_closes_the_connection() {
    let server = serve().await;
    for text in ["boom", "invalid-reply"] {
        let mut socket = server.raw("runner-token").await;
        let message = Message::text(format!(r#"{{"keepalive":"{text}"}}"#));
        socket.send(message).await.unwrap();
        assert_eq!(closed_with(&mut socket).await, 1011, "{text}");
    }
}

#[tokio::test]
async fn a_handler_that_closes_its_own_connection_runs_to_the_end() {
    let server = serve().await;
    let mut socket = server.raw("runner-token").await;
    socket
        .send(Message::text(r#"{"keepalive":"close-me"}"#))
        .await
        .unwrap();
    assert_eq!(closed_with(&mut socket).await, 1000);
    // The step after `close()` still ran, and `on_disconnect` ran once.
    eventually(|| server.hub.log().iter().any(|line| line == "after close")).await;
    eventually(|| server.hub.open_ids().is_empty()).await;
    let log = server.hub.log();
    assert_eq!(log.iter().filter(|line| *line == "disconnect").count(), 1);
}

#[tokio::test]
async fn a_push_from_on_connect_reaches_the_client() {
    let server = serve().await;
    let mut runner = server.connect("welcome-token").await;
    match runner.recv_message().await {
        Some(RunnerEvent::Notice(notice)) => assert_eq!(notice.text, "welcome"),
        other => panic!("{other:?}"),
    }
    assert!(server.hub.log().iter().any(|line| line == "welcome sent"));
}

#[tokio::test]
async fn disconnecting_cleans_up_the_connection() {
    let server = serve().await;
    let runner = server.connect("runner-token").await;
    eventually(|| server.service.connections().len() == 1).await;
    assert_eq!(server.hub.open_ids().len(), 1);
    runner.close().await;
    eventually(|| server.hub.open_ids().is_empty() && server.service.connections().is_empty())
        .await;
    assert_eq!(server.hub.log().last().unwrap(), "disconnect");
    // A push to the closed connection is a closed connection, not a failure.
    let sender = RunnerChannelSender::new(server.service.pusher());
    let error = sender
        .send("gone", &ServerEvent::Offer("late".into()))
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        crucible_server_runtime_rust::channels::SendError::Closed
    ));
}

/// A WebSocket server that is not Crucible: accepts connections one by one
/// and runs `script` on each, so the client's reconnection and keepalive are
/// observed in isolation.
async fn scripted<F, Fut>(connections: usize, script: F) -> std::net::SocketAddr
where
    F: Fn(usize, tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>) -> Fut
        + Send
        + Sync
        + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        for index in 0..connections {
            let (stream, _) = listener.accept().await.unwrap();
            let socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            script(index, socket).await;
        }
    });
    address
}

#[tokio::test]
async fn the_client_reconnects_with_backoff_and_reports_it() {
    let address = scripted(2, |index, mut socket| async move {
        if index == 0 {
            // The first connection ends, as API Gateway's two hours do.
            let _ = socket.close(None).await;
        } else {
            socket
                .send(Message::text(r#"{"offer":"after-reconnect"}"#))
                .await
                .unwrap();
            // Hold it open until the client goes.
            while socket.next().await.is_some() {}
        }
    })
    .await;
    let config = RunnerChannelClient::channel_config(&Config::new(format!("http://{address}")))
        .unwrap()
        .backoff(Backoff {
            base: Duration::from_millis(5),
            max: Duration::from_millis(20),
            max_attempts: None,
        });
    let mut runner = RunnerChannelClient::connect_with(config).await.unwrap();
    assert!(matches!(
        runner.recv().await,
        Some(ChannelEvent::Disconnected(_))
    ));
    assert!(matches!(
        runner.recv().await,
        Some(ChannelEvent::Reconnected)
    ));
    assert!(matches!(
        runner.recv().await,
        Some(ChannelEvent::Message(RunnerEvent::Offer(text))) if text == "after-reconnect"
    ));
    assert!(runner.is_connected());
    runner.close().await;
    assert!(matches!(
        runner.recv().await,
        Some(ChannelEvent::Closed(None))
    ));
}

#[tokio::test]
async fn the_client_pings_to_stay_under_the_idle_timeout() {
    let (pinged, ping) = oneshot::channel();
    let pinged = std::sync::Mutex::new(Some(pinged));
    let address = scripted(1, move |_, mut socket| {
        let pinged = pinged.lock().unwrap().take();
        async move {
            while let Some(Ok(message)) = socket.next().await {
                if matches!(message, Message::Ping(_)) {
                    if let Some(pinged) = pinged {
                        let _ = pinged.send(());
                    }
                    return;
                }
            }
        }
    })
    .await;
    let config = RunnerChannelClient::channel_config(&Config::new(format!("http://{address}")))
        .unwrap()
        .keepalive(Duration::from_millis(30));
    let _runner = RunnerChannelClient::connect_with(config).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), ping)
        .await
        .expect("the client pinged")
        .unwrap();
}

#[tokio::test]
async fn the_client_drops_messages_the_model_does_not_allow() {
    let address = scripted(1, |_, mut socket| async move {
        // An offer breaking `length 1..1024`, then a valid one.
        socket.send(Message::text(r#"{"offer":""}"#)).await.unwrap();
        socket.send(Message::text("not json")).await.unwrap();
        socket
            .send(Message::text(r#"{"cancel":"job-2"}"#))
            .await
            .unwrap();
        while socket.next().await.is_some() {}
    })
    .await;
    let config = Config::new(format!("http://{address}"));
    let mut runner = RunnerChannelClient::connect(&config).await.unwrap();
    assert!(matches!(
        runner.recv().await,
        Some(ChannelEvent::Invalid(_))
    ));
    assert!(matches!(
        runner.recv().await,
        Some(ChannelEvent::Invalid(_))
    ));
    assert!(matches!(
        runner.recv().await,
        Some(ChannelEvent::Message(RunnerEvent::Cancel(text))) if text == "job-2"
    ));
}

/// A server that is not a WebSocket server: answers each connection with
/// the raw HTTP `responses` in turn, or, for `None`, completes the handshake
/// and then closes the socket.
async fn refusing(responses: Vec<Option<&'static str>>) -> std::net::SocketAddr {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        for response in responses {
            let (mut stream, _) = listener.accept().await.unwrap();
            match response {
                Some(raw) => {
                    let mut buffer = [0u8; 4096];
                    let _ = stream.read(&mut buffer).await;
                    stream.write_all(raw.as_bytes()).await.unwrap();
                }
                None => {
                    let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
                    let _ = socket.close(None).await;
                }
            }
        }
        // Keep accepting so later attempts are refused, not reset.
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buffer = [0u8; 4096];
            let _ = stream.read(&mut buffer).await;
            let _ = stream
                .write_all(b"HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\n\r\n")
                .await;
        }
    });
    address
}

fn fast_backoff(
    address: std::net::SocketAddr,
    max_attempts: Option<u32>,
) -> crucible_client_runtime_rust::channel::ChannelConfig {
    RunnerChannelClient::channel_config(&Config::new(format!("http://{address}")))
        .unwrap()
        .backoff(Backoff {
            base: Duration::from_millis(5),
            max: Duration::from_millis(20),
            max_attempts,
        })
}

#[tokio::test]
async fn a_refused_reconnect_with_a_client_error_ends_the_client() {
    let address = refusing(vec![
        None,
        Some("HTTP/1.1 401 Unauthorized\r\ncontent-length: 0\r\n\r\n"),
    ])
    .await;
    let mut runner = RunnerChannelClient::connect_with(fast_backoff(address, None))
        .await
        .unwrap();
    assert!(matches!(
        runner.recv().await,
        Some(ChannelEvent::Disconnected(_))
    ));
    assert!(matches!(
        runner.recv().await,
        Some(ChannelEvent::Closed(Some(_)))
    ));
    assert!(runner.recv().await.is_none());
}

#[tokio::test]
async fn transient_refusals_are_retried_until_the_attempts_run_out() {
    // 503, 503 and then the catch-all 503: three attempts allowed, none opens.
    let address = refusing(vec![
        None,
        Some("HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\n\r\n"),
    ])
    .await;
    let mut runner = RunnerChannelClient::connect_with(fast_backoff(address, Some(3)))
        .await
        .unwrap();
    assert!(matches!(
        runner.recv().await,
        Some(ChannelEvent::Disconnected(_))
    ));
    match runner.recv().await {
        Some(ChannelEvent::Closed(Some(reason))) => {
            assert!(reason.contains("out of reconnect attempts"), "{reason}");
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn http_rejects_malformed_browser_credentials_before_the_channel_opens() {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    let server = serve().await;
    for offers in [
        "crucible.json.v1, crucible.bearer.!!!",
        "crucible.bearer.cnVubmVyLXRva2Vu",
    ] {
        let mut request = format!("ws://{}/runner/socket", server.address)
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert("sec-websocket-protocol", offers.parse().unwrap());
        let Err(tokio_tungstenite::tungstenite::Error::Http(response)) =
            tokio_tungstenite::connect_async(request).await
        else {
            panic!("the handshake should return HTTP 400");
        };
        assert_eq!(response.status(), 400);
        assert!(response.headers().get("sec-websocket-protocol").is_none());
    }
    assert!(server.hub.log().is_empty());
}

#[tokio::test]
async fn http_selects_the_public_protocol_across_repeated_request_headers() {
    let server = serve().await;
    let _ = rustls::crypto::ring::default_provider().install_default();
    let response = reqwest::Client::new()
        .get(format!("http://{}/runner/socket", server.address))
        .header("connection", "upgrade")
        .header("upgrade", "websocket")
        .header("sec-websocket-version", "13")
        .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
        .header("sec-websocket-protocol", "crucible.bearer.cnVubmVyLXRva2Vu")
        .header("sec-websocket-protocol", "crucible.json.v1")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 101);
    assert_eq!(
        response.headers()["sec-websocket-protocol"],
        "crucible.json.v1"
    );
    assert_eq!(server.hub.log()[0], "connect runner-7");
}
