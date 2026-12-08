//! HTTP request and response body types.
//!
//! On native targets, [`Body`] and [`Response`] are aliases for
//! `axum::body::Body` and `axum::response::Response`, keeping the existing
//! public signatures identical. On `wasm32`, [`Body`] wraps an unsync boxed
//! HTTP body so single-threaded `!Send` streams work without `axum` or `tokio`.

#[cfg(not(target_arch = "wasm32"))]
pub type Body = axum::body::Body;

#[cfg(not(target_arch = "wasm32"))]
pub type Response<T = Body> = axum::response::Response<T>;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) type BodyDataStream = axum::body::BodyDataStream;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) type BodyStreamError = axum::Error;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn body_stream_error(error: std::io::Error) -> BodyStreamError {
    axum::Error::new(error)
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) async fn read_body_bytes(
    body: Body,
    limit: usize,
) -> Result<bytes::Bytes, BodyReadError> {
    match axum::body::to_bytes(body, limit).await {
        Ok(bytes) => Ok(bytes),
        Err(error) => {
            let limited = std::error::Error::source(&error)
                .is_some_and(|cause| cause.is::<http_body_util::LengthLimitError>());
            if limited {
                Err(BodyReadError::LengthLimit)
            } else {
                Err(BodyReadError::Other)
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
mod wasm {
    use std::fmt;
    use std::pin::Pin;
    use std::task::{Context, Poll};

    use bytes::{BufMut, Bytes, BytesMut};
    use futures_util::{Stream, TryStream, TryStreamExt};
    use http_body::{Body as HttpBody, Frame, SizeHint};
    use http_body_util::{BodyExt, Empty, Full, StreamBody};

    /// Error returned while reading or streaming a [`Body`] on `wasm32`.
    #[derive(Debug)]
    pub struct BodyError(Box<dyn std::error::Error + 'static>);

    impl BodyError {
        pub fn new(error: impl Into<Box<dyn std::error::Error + 'static>>) -> Self {
            Self(error.into())
        }
    }

    impl fmt::Display for BodyError {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            fmt::Display::fmt(&self.0, f)
        }
    }

    impl std::error::Error for BodyError {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            Some(&*self.0)
        }
    }

    /// HTTP request and response body for `wasm32` hosts (`!Send` streams supported).
    pub struct Body {
        inner: Pin<Box<dyn HttpBody<Data = Bytes, Error = BodyError> + 'static>>,
    }

    impl fmt::Debug for Body {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("Body").finish_non_exhaustive()
        }
    }

    impl Default for Body {
        fn default() -> Self {
            Self::empty()
        }
    }

    impl Body {
        pub fn empty() -> Self {
            Self {
                inner: Box::pin(Empty::new().map_err(|never| match never {})),
            }
        }

        pub fn new<B>(body: B) -> Self
        where
            B: HttpBody<Data = Bytes> + 'static,
            B::Error: Into<Box<dyn std::error::Error + 'static>>,
        {
            Self {
                inner: Box::pin(body.map_err(BodyError::new)),
            }
        }

        pub fn from_stream<S, O, E>(stream: S) -> Self
        where
            S: TryStream<Ok = O, Error = E> + 'static,
            O: Into<Bytes> + 'static,
            E: Into<Box<dyn std::error::Error + 'static>> + 'static,
        {
            let frames = stream
                .map_ok(|chunk| Frame::data(chunk.into()))
                .map_err(BodyError::new);
            Self {
                inner: Box::pin(StreamBody::new(frames)),
            }
        }

        pub fn into_data_stream(self) -> BodyDataStream {
            BodyDataStream { body: self }
        }
    }

    impl HttpBody for Body {
        type Data = Bytes;
        type Error = BodyError;

        fn poll_frame(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
        ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
            self.inner.as_mut().poll_frame(cx)
        }

        fn is_end_stream(&self) -> bool {
            self.inner.is_end_stream()
        }

        fn size_hint(&self) -> SizeHint {
            self.inner.size_hint()
        }
    }

    impl From<Bytes> for Body {
        fn from(bytes: Bytes) -> Self {
            Self {
                inner: Box::pin(Full::new(bytes).map_err(|never| match never {})),
            }
        }
    }

    impl From<Vec<u8>> for Body {
        fn from(bytes: Vec<u8>) -> Self {
            Self::from(Bytes::from(bytes))
        }
    }

    impl From<String> for Body {
        fn from(text: String) -> Self {
            Self::from(Bytes::from(text))
        }
    }

    impl From<&'static [u8]> for Body {
        fn from(bytes: &'static [u8]) -> Self {
            Self::from(Bytes::from_static(bytes))
        }
    }

    impl From<&'static str> for Body {
        fn from(text: &'static str) -> Self {
            Self::from(Bytes::from_static(text.as_bytes()))
        }
    }

    impl From<()> for Body {
        fn from((): ()) -> Self {
            Self::empty()
        }
    }

    /// Data-chunk stream produced by [`Body::into_data_stream`].
    pub struct BodyDataStream {
        body: Body,
    }

    impl Stream for BodyDataStream {
        type Item = Result<Bytes, BodyError>;

        fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            loop {
                match Pin::new(&mut self.body).poll_frame(cx) {
                    Poll::Pending => return Poll::Pending,
                    Poll::Ready(None) => return Poll::Ready(None),
                    Poll::Ready(Some(Err(error))) => return Poll::Ready(Some(Err(error))),
                    Poll::Ready(Some(Ok(frame))) => {
                        if let Ok(data) = frame.into_data() {
                            return Poll::Ready(Some(Ok(data)));
                        }
                    }
                }
            }
        }
    }

    pub(crate) fn body_stream_error(error: std::io::Error) -> BodyError {
        BodyError::new(error)
    }

    /// Collects all data frames of `body` up to `limit` bytes.
    pub async fn to_bytes(mut body: Body, limit: usize) -> Result<Bytes, super::BodyReadError> {
        let mut buf = BytesMut::new();
        while let Some(frame) = body.frame().await {
            let frame = frame.map_err(|_| super::BodyReadError::Other)?;
            if let Ok(data) = frame.into_data() {
                if buf.len().saturating_add(data.len()) > limit {
                    return Err(super::BodyReadError::LengthLimit);
                }
                buf.put_slice(&data);
            }
        }
        Ok(buf.freeze())
    }
}

#[cfg(target_arch = "wasm32")]
pub use wasm::{Body, BodyDataStream, BodyError};

#[cfg(target_arch = "wasm32")]
pub type Response<T = Body> = http::Response<T>;

#[cfg(target_arch = "wasm32")]
pub(crate) type BodyStreamError = BodyError;

#[cfg(target_arch = "wasm32")]
pub(crate) use wasm::body_stream_error;

#[cfg(target_arch = "wasm32")]
pub(crate) async fn read_body_bytes(
    body: Body,
    limit: usize,
) -> Result<bytes::Bytes, BodyReadError> {
    wasm::to_bytes(body, limit).await
}

pub(crate) enum BodyReadError {
    LengthLimit,
    Other,
}

/// Collects a [`Body`] into contiguous bytes up to `limit`.
#[cfg(target_arch = "wasm32")]
pub async fn to_bytes(body: Body, limit: usize) -> Result<bytes::Bytes, BodyError> {
    match wasm::to_bytes(body, limit).await {
        Ok(bytes) => Ok(bytes),
        Err(BodyReadError::LengthLimit) => Err(BodyError::new(std::io::Error::other(format!(
            "body exceeded limit of {limit} bytes"
        )))),
        Err(BodyReadError::Other) => {
            Err(BodyError::new(std::io::Error::other("could not read body")))
        }
    }
}

/// Builds a [`Response`] with a status code, headers, and body.
pub(crate) fn response_with(
    status: http::StatusCode,
    headers: impl IntoIterator<Item = (http::HeaderName, http::HeaderValue)>,
    body: Body,
) -> Response {
    let mut response = Response::new(body);
    *response.status_mut() = status;
    for (name, value) in headers {
        response.headers_mut().insert(name, value);
    }
    response
}
