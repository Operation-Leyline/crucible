use axum::http::{HeaderName, request::Parts};

pub(crate) const MAX_TOKEN_BYTES: usize = 64 * 1024;

pub(crate) fn bearer_token<'a>(request: &'a Parts, name: &HeaderName) -> Option<&'a str> {
    let mut headers = request.headers.get_all(name).iter();
    let (scheme, token) = headers.next()?.to_str().ok()?.split_once(' ')?;
    (headers.next().is_none()
        && scheme.eq_ignore_ascii_case("Bearer")
        && !token.is_empty()
        && token.len() <= MAX_TOKEN_BYTES
        && !token.contains(char::is_whitespace))
    .then_some(token)
}
