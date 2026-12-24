//! Where a generated channel client sends its bearer token: not over an
//! unencrypted connection to another machine, and not to an anonymous channel.

mod runner {
    include!(concat!(env!("OUT_DIR"), "/runner_channel_client.rs"));
}

mod board {
    include!(concat!(env!("OUT_DIR"), "/anonymous_channel_client.rs"));
}

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use board::BoardChannelClient;
use crucible_client_runtime_rust::channel::{Backoff, ChannelError, ChannelEvent};
use crucible_client_runtime_rust::{Config, Token};
use runner::RunnerChannelClient;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};

/// Accepts channels, reports each handshake's `Authorization`, and closes
/// the connection at once. The unspecified address reaches it too, and
/// stands in for another machine: it is not a loopback address.
async fn server() -> (u16, mpsc::UnboundedReceiver<Option<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (seen, handshakes) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let seen = seen.clone();
            #[allow(clippy::result_large_err)]
            let report =
                move |request: &Request, response: Response| -> Result<Response, ErrorResponse> {
                    let value = request.headers().get("authorization");
                    let _ = seen.send(value.map(|value| value.to_str().unwrap().to_owned()));
                    Ok(response)
                };
            if let Ok(mut socket) = tokio_tungstenite::accept_hdr_async(stream, report).await {
                let _ = socket.close(None).await;
            }
        }
    });
    (port, handshakes)
}

fn assert_refused(reason: &str, address: &str) {
    assert_eq!(
        reason,
        format!(
            "invalid channel request: refusing to send credentials over an unencrypted connection to {address}: use https, or set allow_plaintext_credentials"
        )
    );
}

#[tokio::test]
async fn a_token_is_refused_over_an_unencrypted_channel_to_another_machine() {
    let (port, mut handshakes) = server().await;
    for (endpoint, named) in [
        ("http://0.0.0.0", format!("ws://0.0.0.0:{port}")),
        ("ws://0.0.0.0", format!("ws://0.0.0.0:{port}")),
        (
            "http://user:secret@localhost.example.com",
            format!("ws://localhost.example.com:{port}"),
        ),
        (
            "http://127.0.0.1.example.com",
            format!("ws://127.0.0.1.example.com:{port}"),
        ),
    ] {
        let config = Config::new(format!("{endpoint}:{port}"));
        for config in [
            config.clone().token(Token::fixed("secret-token")),
            config.header(
                reqwest::header::AUTHORIZATION,
                reqwest::header::HeaderValue::from_static("Basic secret"),
            ),
        ] {
            let error = RunnerChannelClient::connect(&config).await.err().unwrap();
            assert!(matches!(error, ChannelError::Invalid(_)), "{error}");
            assert_refused(&error.to_string(), &named);
        }
    }
    assert!(handshakes.try_recv().is_err());
}

#[tokio::test]
async fn an_unencrypted_channel_opens_to_this_machine_without_a_token_or_when_allowed() {
    let (port, mut handshakes) = server().await;
    let token = || Token::fixed("token-1");
    let remote = Config::new(format!("http://0.0.0.0:{port}"));
    for (config, sent) in [
        (
            Config::new(format!("http://127.0.0.1:{port}")).token(token()),
            true,
        ),
        (
            Config::new(format!("ws://LOCALHOST:{port}")).token(token()),
            true,
        ),
        (remote.clone(), false),
        (
            remote.token(token()).allow_plaintext_credentials(true),
            true,
        ),
    ] {
        RunnerChannelClient::connect(&config).await.unwrap();
        let expected = sent.then(|| "Bearer token-1".to_owned());
        assert_eq!(handshakes.recv().await.unwrap(), expected);
    }
}

#[tokio::test]
async fn a_token_that_first_appears_on_a_reconnect_is_refused_for_good() {
    let (port, mut handshakes) = server().await;
    let asked = Arc::new(AtomicUsize::new(0));
    let provider = {
        let asked = asked.clone();
        Token::provider(move || {
            let first = asked.fetch_add(1, Ordering::Relaxed) == 0;
            async move { (!first).then(|| "secret-token".to_owned()) }
        })
    };
    let config = Config::new(format!("http://0.0.0.0:{port}")).token(provider);
    let config = RunnerChannelClient::channel_config(&config)
        .unwrap()
        .backoff(Backoff {
            base: Duration::from_millis(1),
            max: Duration::from_millis(5),
            max_attempts: None,
        });
    let mut runner = RunnerChannelClient::connect_with(config).await.unwrap();
    assert!(matches!(
        runner.recv().await,
        Some(ChannelEvent::Disconnected(_))
    ));
    let Some(ChannelEvent::Closed(Some(reason))) = runner.recv().await else {
        panic!("expected the client to end");
    };
    assert_refused(&reason, &format!("ws://0.0.0.0:{port}"));
    assert_eq!(asked.load(Ordering::Relaxed), 2);
    assert_eq!(handshakes.recv().await.unwrap(), None);
    assert!(handshakes.try_recv().is_err());
}

#[tokio::test]
async fn an_anonymous_channel_never_carries_the_token() {
    let (port, mut handshakes) = server().await;
    // Also unencrypted to another machine: there is nothing to refuse.
    for host in ["127.0.0.1", "0.0.0.0"] {
        let config = Config::new(format!("http://{host}:{port}")).token(Token::fixed("secret"));
        BoardChannelClient::connect(&config).await.unwrap();
        assert_eq!(handshakes.recv().await.unwrap(), None);
        let settings = BoardChannelClient::channel_config(&config)
            .unwrap()
            .token(Token::fixed("secret"));
        BoardChannelClient::connect_with(settings).await.unwrap();
        assert_eq!(handshakes.recv().await.unwrap(), None);
    }
}
