use crate::{Hook, MaybeSendSync, Response};
use http::request::Parts;

/// Endpoint authentication also covers messages that have no operation.
pub enum EndpointAdmission {
    Admit,
    Respond(Response),
}

pub trait EndpointGuard: MaybeSendSync + 'static {
    fn admit<'a>(&'a self, request: &'a Parts) -> Hook<'a, EndpointAdmission>;
}

impl<F> EndpointGuard for F
where
    F: Fn(&Parts) -> EndpointAdmission + MaybeSendSync + 'static,
{
    fn admit<'a>(&'a self, request: &'a Parts) -> Hook<'a, EndpointAdmission> {
        Hook::Ready(self(request))
    }
}
