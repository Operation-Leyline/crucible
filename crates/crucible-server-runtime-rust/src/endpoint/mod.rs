//! Admission for dedicated endpoints, before transport middleware and parsing.
mod endpoint_guard;

pub use endpoint_guard::{EndpointAdmission, EndpointGuard};
#[doc(hidden)]
pub mod bearer_challenge;
mod principal;
mod token_kind;
pub use principal::Principal;
pub use token_kind::TokenKind;
