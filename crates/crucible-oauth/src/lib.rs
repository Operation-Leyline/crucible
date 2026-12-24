//! Transport-independent OAuth authorization server for public clients.
//!
//! Use a separate store namespace for each issuer. Only pass trusted client
//! records and authenticated consent decisions to the core. Authenticate the
//! console session and protect decisions against CSRF in the hosting service.
//! The native `auth` feature connects access tokens to Crucible authentication.
#![forbid(unsafe_code)]

mod clock;
mod core;
pub mod crypto;
mod memory_store;
mod model;
pub mod redirect;
mod store;
#[cfg(all(feature = "auth", not(target_arch = "wasm32")))]
mod verifier;

pub use clock::{Clock, ManualClock, SystemClock};
pub use core::OAuthCore;
pub use memory_store::MemoryOAuthStore;
pub use model::*;
pub use store::{
    DcrRateLimiter, OAuthStore, OAuthStoreError, RefreshLookup, RotateOutcome, StoreResult,
};
#[cfg(all(feature = "auth", not(target_arch = "wasm32")))]
pub use verifier::{GrantAuthorizer, GrantCheck, OAuthTokenVerifier};

#[cfg(all(feature = "cimd", not(target_arch = "wasm32")))]
mod cimd;
#[cfg(all(feature = "cimd", not(target_arch = "wasm32")))]
pub use cimd::{CimdEntry, CimdPolicy, CimdStore};

#[cfg(all(feature = "server", not(target_arch = "wasm32")))]
mod server;
#[cfg(all(feature = "server", not(target_arch = "wasm32")))]
pub use server::OAuthServer;

#[cfg(all(any(feature = "server", feature = "cimd"), not(target_arch = "wasm32")))]
mod client_metadata;

#[cfg(all(
    test,
    feature = "server",
    feature = "cimd",
    not(target_arch = "wasm32")
))]
mod real_client_tests;
