use axum::body::{Body, to_bytes};
use http::{HeaderMap, Response, StatusCode};
use serde_json::Value;
use std::fmt;

/// The header the Crucible JSON protocol names an error in.
pub(crate) const ERROR_HEADER: &str = "x-crucible-error";

/// What a request was answered with: its status, the error it names (if
/// any) and its JSON body (if it has one). Parity probes and contract
/// adapters return it; build one by hand for a service reached without HTTP.
#[derive(Clone, Debug, PartialEq)]
pub struct Observation {
    pub status: StatusCode,
    /// The error's wire code: the `X-Crucible-Error` header, else the body's
    /// `__type`.
    pub error: Option<String>,
    /// The body, when it is JSON.
    pub body: Option<Value>,
}

impl Observation {
    pub fn new(status: StatusCode) -> Self {
        Self {
            status,
            error: None,
            body: None,
        }
    }

    pub fn with_error(mut self, error: impl Into<String>) -> Self {
        self.error = Some(error.into());
        self
    }

    pub fn with_body(mut self, body: Value) -> Self {
        self.body = Some(body);
        self
    }

    /// Reads a response as the Crucible JSON protocol writes it.
    pub fn from_parts(status: StatusCode, headers: &HeaderMap, body: &[u8]) -> Self {
        let body = serde_json::from_slice::<Value>(body).ok();
        let error = headers
            .get(ERROR_HEADER)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
            .or_else(|| {
                body.as_ref()
                    .and_then(|body| body.get("__type"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            });
        Self {
            status,
            error,
            body,
        }
    }

    /// Buffers the response's body and reads it with [`from_parts`](Self::from_parts).
    /// A body that cannot be read counts as empty.
    pub async fn from_response(response: Response<Body>) -> Self {
        let (parts, body) = response.into_parts();
        let bytes = to_bytes(body, usize::MAX).await.unwrap_or_default();
        Self::from_parts(parts.status, &parts.headers, &bytes)
    }

    pub fn is_success(&self) -> bool {
        self.status.is_success()
    }

    /// A 4xx: the request was refused, as a malformed or forbidden one should be.
    pub fn is_refusal(&self) -> bool {
        self.status.is_client_error()
    }

    /// A 5xx: the service failed, which is never the right answer to a bad request.
    pub fn is_failure(&self) -> bool {
        self.status.is_server_error()
    }

    /// Whether the error code is `code`.
    pub fn is_error(&self, code: &str) -> bool {
        self.error.as_deref() == Some(code)
    }
}

impl fmt::Display for Observation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.status.as_u16())?;
        if let Some(error) = &self.error {
            write!(f, " {error}")?;
        }
        Ok(())
    }
}
