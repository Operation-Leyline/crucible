//! Test helpers for services built on Crucible. Add it under
//! `[dev-dependencies]`: nothing in it belongs in a production build.
//!
//! Four modules, each usable alone:
//!
//! - [`conformance`] holds every response a test receives to the service's
//!   compiled model: the status, the declared errors, required members, no
//!   undeclared member or unexpected `null`, and each value's type, length,
//!   range, pattern and enum. [`Contract::check`](conformance::Contract::check)
//!   is a pure function; [`ConformanceLayer`](conformance::ConformanceLayer)
//!   and [`enforce`](conformance::enforce) put it in front of an Axum router
//!   or any Tower service, so every suite that drives the service is checked
//!   without asking.
//! - [`auth`] mints JWTs with deterministic RS256, ES256 and EdDSA test keys,
//!   builds `crucible_auth` principals, API keys and authenticators, and
//!   lists the credentials a verifier must refuse, all without a network.
//! - [`parity`] runs an authorization matrix: every operation the model
//!   declares, asked as every test actor, answers as the caller's table says,
//!   and an operation the table forgets is a failure rather than a gap.
//! - [`contracts`] checks the pagination and idempotency promises Crucible
//!   services make, through closures over the service, so it assumes no
//!   store.
//!
//! What the modules share is [`Observation`]: what a request was answered
//! with, read from an HTTP response or built by hand.
//!
//! None of it is specific to a cloud, a store or a product: the model comes
//! from the caller, as a [`crucible_ir::ir::Service`], a compiled
//! `crucible-model.json`, or (with the `package` feature) a `.cru` package.

pub mod auth;
pub mod conformance;
pub mod contracts;
pub mod parity;

mod observation;

pub use observation::Observation;
