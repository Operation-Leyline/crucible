//! Holds every response a test receives to the service's model: the
//! operation's status and declared errors, required members, no undeclared
//! member or unexpected `null`, and each value's type, length, range,
//! pattern and enum.
//!
//! [`Contract::check`] is the check itself, a pure function of the request
//! line and the response; [`ConformanceLayer`] (or the [`enforce`]
//! middleware) runs it on every response a service under test sends.
//!
//! ```no_run
//! # fn router() -> axum::Router { axum::Router::new() }
//! use crucible_test::conformance::{Contract, enforce_layer};
//!
//! // The compiled model a model package exports, or `Contract::new(service)`.
//! let compiled = std::fs::read_to_string("crucible-model.json").unwrap();
//! let contract = Contract::from_snapshot(&compiled).expect("the compiled model loads");
//! let app = router().layer(enforce_layer(contract));
//! ```
//!
//! Errors are matched by the `X-Crucible-Error` header (else the body's
//! `__type`) against the errors the operation declares, or, for a request
//! no operation serves, the service's own. The errors the framework answers
//! outside any model (`UnauthenticatedException`, `ConflictException`,
//! `MethodNotAllowed`, ...) conform unless
//! [`Contract::allow_framework_errors`] turns them off.

mod contract;
mod contract_error;
mod finding;
mod layer;
mod values;
mod violation;

pub use contract::Contract;
pub use contract_error::ContractError;
pub use finding::{Finding, FindingKind};
pub use layer::{ConformanceLayer, ConformanceService, enforce, enforce_layer};
pub use violation::{Recorder, Violation};
