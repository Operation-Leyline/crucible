use http::{HeaderName, HeaderValue, StatusCode, header, request::Parts};

use crate::body::{Body, Response, response_with};

/// Browser access for the origins explicitly permitted by [`super::McpConfig`].
pub struct McpCors {
    allow_headers: HeaderValue,
}

impl Default for McpCors {
    fn default() -> Self {
        Self::new()
    }
}

impl McpCors {
    /// Allow Content-Type, Authorization and MCP-Protocol-Version.
    pub fn new() -> Self {
        Self {
            allow_headers: HeaderValue::from_static(
                "Content-Type, Authorization, MCP-Protocol-Version",
            ),
        }
    }

    /// Permit an additional request header on preflight.
    pub fn allow_header(mut self, name: HeaderName) -> Self {
        if !self.allows(name.as_str()) {
            self.allow_headers = HeaderValue::from_str(&format!(
                "{}, {}",
                self.allow_headers.to_str().unwrap(),
                name
            ))
            .expect("valid header names");
        }
        self
    }

    fn allows(&self, name: &str) -> bool {
        self.allow_headers
            .to_str()
            .expect("valid header names")
            .split(", ")
            .any(|allowed| allowed.eq_ignore_ascii_case(name))
    }

    pub(super) fn preflight(&self, request: &Parts) -> Response {
        let mut methods = request
            .headers
            .get_all(header::ACCESS_CONTROL_REQUEST_METHOD)
            .iter();
        if methods.next().is_none_or(|m| m != "POST")
            || methods.next().is_some()
            || request
                .headers
                .get_all(header::ACCESS_CONTROL_REQUEST_HEADERS)
                .iter()
                .any(|value| {
                    value.to_str().map_or(true, |list| {
                        list.split(',').any(|name| !self.allows(name.trim()))
                    })
                })
        {
            return response_with(StatusCode::FORBIDDEN, [], Body::empty());
        }
        response_with(
            StatusCode::NO_CONTENT,
            [
                (
                    header::ACCESS_CONTROL_ALLOW_METHODS,
                    HeaderValue::from_static("POST, OPTIONS"),
                ),
                (
                    header::ACCESS_CONTROL_ALLOW_HEADERS,
                    self.allow_headers.clone(),
                ),
                (
                    header::ACCESS_CONTROL_MAX_AGE,
                    HeaderValue::from_static("600"),
                ),
            ],
            Body::empty(),
        )
    }

    pub(super) fn decorate(response: &mut Response, origin: HeaderValue) {
        let headers = response.headers_mut();
        headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
        headers.append(header::VARY, HeaderValue::from_static("Origin"));
        headers.insert(
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            HeaderValue::from_static("WWW-Authenticate, X-Request-Id"),
        );
    }
}
