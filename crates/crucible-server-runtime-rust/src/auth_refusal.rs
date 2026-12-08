use std::fmt;

use http::{HeaderMap, StatusCode};

use crate::{Body, Response};

/// A framework authentication/authorization refusal, independent of modeled errors.
/// Return it from middleware with `?`; every protocol preserves its HTTP status
/// and challenge. Applications can also supply a response with `Job::respond`.
#[derive(Debug, Clone)]
pub struct AuthRefusal {
    status: StatusCode,
    headers: HeaderMap,
}

impl AuthRefusal {
    pub fn unauthorized(headers: HeaderMap) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            headers,
        }
    }
    pub fn forbidden(headers: HeaderMap) -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            headers,
        }
    }
    pub(crate) fn response(&self) -> Response {
        let mut response = Response::new(Body::empty());
        *response.status_mut() = self.status;
        *response.headers_mut() = self.headers.clone();
        response
    }
}
impl fmt::Display for AuthRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.status)
    }
}
impl std::error::Error for AuthRefusal {}
