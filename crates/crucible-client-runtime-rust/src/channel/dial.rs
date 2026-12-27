use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Error as WsError;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async_with_config};

use super::{ChannelConfig, ChannelError};
use crucible_wire::channel::MAX_MESSAGE_BYTES;

pub(crate) type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Opens one connection: the credentials asked for afresh, the handshake
/// refused with its status if the service refuses it.
pub(crate) async fn dial(config: &ChannelConfig) -> Result<Socket, ChannelError> {
    let mut request = config
        .url
        .as_str()
        .into_client_request()
        .map_err(|error| ChannelError::Invalid(error.to_string()))?;
    for (name, value) in &config.headers {
        request.headers_mut().insert(name.clone(), value.clone());
    }
    if let Some(token) = &config.token
        && let Some(token) = token.get().await.filter(|token| !token.is_empty())
    {
        request.headers_mut().insert(
            http::header::AUTHORIZATION,
            http::HeaderValue::from_str(&format!("Bearer {token}"))
                .map_err(|error| ChannelError::Invalid(error.to_string()))?,
        );
    }
    if !config.allow_plaintext_credentials
        && request.headers().contains_key(http::header::AUTHORIZATION)
    {
        let uri = request.uri();
        crate::plaintext::refuse(
            uri.scheme_str().unwrap_or_default(),
            uri.host().unwrap_or_default(),
            uri.port_u16(),
        )
        .map_err(ChannelError::Invalid)?;
    }
    let socket_config = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_MESSAGE_BYTES));
    // Channel messages are small: send each at once rather than wait out
    // Nagle's algorithm and the peer's delayed acknowledgements.
    let connecting = connect_async_with_config(request, Some(socket_config), true);
    match tokio::time::timeout(config.connect_timeout, connecting).await {
        Err(_) => Err(ChannelError::Transport("connecting timed out".into())),
        Ok(Ok((socket, _))) => Ok(socket),
        Ok(Err(WsError::Http(response))) => {
            let status = response.status().as_u16();
            let body = response
                .into_body()
                .map(|body| String::from_utf8_lossy(&body).into_owned())
                .unwrap_or_default();
            Err(ChannelError::Refused { status, body })
        }
        Ok(Err(error)) => Err(ChannelError::Transport(error.to_string())),
    }
}

/// Whether a refusal will not change by trying again: the credentials or
/// the request are wrong, not the service busy.
pub(crate) fn permanent(error: &ChannelError) -> bool {
    match error {
        ChannelError::Refused { status, .. } => {
            (400..500).contains(status) && !matches!(status, 408 | 429)
        }
        ChannelError::Invalid(_) => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_dialled_channel_sends_without_delay() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            tokio_tungstenite::accept_async(stream).await.unwrap()
        });
        let config = ChannelConfig::new(&crate::Config::new(url), "/").unwrap();
        let socket = dial(&config).await.unwrap();
        let MaybeTlsStream::Plain(stream) = socket.get_ref() else {
            panic!("a ws:// channel is plain TCP");
        };
        assert!(stream.nodelay().unwrap());
        server.await.unwrap();
    }
}
