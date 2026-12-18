use http::header::AUTHORIZATION;
use http::{HeaderMap, HeaderValue, Request};

/// A credential that must be refused, as the `Authorization` header values
/// a request carries: none for a missing credential, two for a duplicated one.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct NegativeCase {
    /// What is wrong with it, for a failure message.
    pub name: String,
    pub authorization: Vec<HeaderValue>,
}

impl NegativeCase {
    pub fn new(name: impl Into<String>, authorization: Vec<HeaderValue>) -> Self {
        Self {
            name: name.into(),
            authorization,
        }
    }

    /// `Authorization: Bearer <token>`.
    pub fn bearer(name: impl Into<String>, token: &str) -> Self {
        Self::new(name, vec![value(&format!("Bearer {token}"))])
    }

    /// Replaces the `Authorization` headers in `headers` with this case's.
    pub fn apply(&self, headers: &mut HeaderMap) {
        headers.remove(AUTHORIZATION);
        for value in &self.authorization {
            headers.append(AUTHORIZATION, value.clone());
        }
    }

    /// [`apply`](Self::apply) to a request's headers.
    pub fn apply_to<B>(&self, request: &mut Request<B>) {
        self.apply(request.headers_mut());
    }
}

/// `Authorization` headers that are wrong however good the token in them:
/// missing, empty, a scheme without a token, another scheme, a token
/// without a scheme, extra whitespace, two tokens, two headers, and a token
/// that is not a JWT. `valid_token` is a token the verifier would accept.
pub fn malformed_bearers(valid_token: &str) -> Vec<NegativeCase> {
    let one = |name: &str, text: String| NegativeCase::new(name, vec![value(&text)]);
    vec![
        NegativeCase::new("missing Authorization header", Vec::new()),
        one("empty Authorization header", String::new()),
        one("Bearer scheme without a token", "Bearer".into()),
        one("Bearer scheme and a space, no token", "Bearer ".into()),
        one("Basic scheme", format!("Basic {valid_token}")),
        one("token without a scheme", valid_token.to_owned()),
        one(
            "two spaces after the scheme",
            format!("Bearer  {valid_token}"),
        ),
        one("two tokens", format!("Bearer {valid_token} {valid_token}")),
        one("not a JWT", "Bearer not-a-jwt".into()),
        one("JWT with an empty signature", {
            let unsigned = valid_token
                .rsplit_once('.')
                .map_or(valid_token, |(head, _)| head);
            format!("Bearer {unsigned}.")
        }),
        NegativeCase::new(
            "duplicate Authorization headers",
            vec![
                value(&format!("Bearer {valid_token}")),
                value(&format!("Bearer {valid_token}")),
            ],
        ),
    ]
}

fn value(text: &str) -> HeaderValue {
    HeaderValue::from_str(text).expect("test credentials are visible ASCII")
}
