//! An authorization parity matrix: every operation the model declares,
//! asked as every test actor, answers as the caller's table says.
//!
//! The table is the oracle, so a change to it is a change to the policy and
//! reviews as one. [`Parity::run`] checks two things:
//!
//! - **Completeness.** Every operation of the compiled model has an
//!   expectation for every actor, or is exempt with a reason. A new
//!   operation, or one the table misnames, fails the run instead of going
//!   unchecked.
//! - **Accuracy.** Every `(operation, actor)` cell is answered as expected:
//!   [`Expect::Allow`], [`Expect::Deny`], [`Expect::Unauthenticated`], or a
//!   rule of the caller's own ([`Expect::satisfies`], [`Expect::hidden`]).
//!
//! The probe is an async closure the caller writes: it turns a cell into a
//! request (over HTTP, `Crucible::handle`, or a direct call) and returns the
//! [`Observation`](crate::Observation). On failure the report prints the
//! whole matrix with each differing cell marked.
//!
//! ```no_run
//! # async fn example(service: &crucible_ir::ir::Service) {
//! use crucible_test::Observation;
//! use crucible_test::parity::{Expect, Parity};
//!
//! let report = Parity::new(service)
//!     .actor("admin", "admin-token")
//!     .actor("reader", "reader-token")
//!     .actor("anonymous", "")
//!     .expect_all("Health", Expect::Allow)
//!     .expect_unauthenticated("anonymous")
//!     .expect_where(|op| op.ir().readonly, "reader", Expect::Allow)
//!     .row("DeleteBook", [("admin", Expect::Allow), ("reader", Expect::Deny)])
//!     .run(|probe| async move {
//!         // Build the request for `probe.operation` as `probe.caller`.
//!         Observation::new(http::StatusCode::OK)
//!     })
//!     .await;
//! report.assert_ok();
//! # }
//! ```

mod expect;
mod probe;
mod report;
mod runner;

pub use expect::{Expect, Verdict};
pub use probe::{OperationRef, Probe};
pub use report::{Coverage, ParityReport, ProbedCell};
pub use runner::Parity;
