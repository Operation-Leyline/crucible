//! The pagination and idempotency promises a Crucible service makes,
//! checked through closures over the service, so nothing here knows its
//! store, its transport or its keys.
//!
//! - [`Pagination`]: a listing ends, lists every item once, keeps to the
//!   page size, and refuses a page token that was altered, expired, or
//!   issued to another caller (`PageTokens`).
//! - [`Idempotency`]: a retry replays the first success without running
//!   again, a token reused for a different request is a conflict, a token
//!   is bound to its caller, and a failed attempt is released or held as
//!   its point of no return says (`Idempotency`, `commit`, `abandon`).
//!
//! Each check is an `async fn` returning `Result<_, ContractViolation>`;
//! the violation lists every problem it found, so `.unwrap()` in a test
//! prints them all.
//!
//! ```no_run
//! use crucible_test::Observation;
//! use crucible_test::contracts::{OversizedPage, Page, PageRequest, Pagination};
//!
//! # async fn example() {
//! // `fetch` asks the service under test for one page as a caller.
//! let pages = Pagination::new(|caller: String, request: PageRequest| async move {
//!     let _ = (caller, request);
//!     Ok::<_, Observation>(Page::new(vec![1, 2], None))
//! });
//! let alice = "alice-token".to_owned();
//! pages.lists_exactly(&alice, Some(2), [1, 2], |item: &i32| *item).await.unwrap();
//! pages.bounds_page_size(&alice, 50, OversizedPage::Refused).await.unwrap();
//! pages.refuses_page_size(&alice, 0).await.unwrap();
//! # }
//! ```

mod contract_violation;
mod idempotency;
mod pagination;

pub use contract_violation::ContractViolation;
pub use idempotency::{AfterFailure, CrossCaller, Idempotency, IdempotentRequest};
pub use pagination::{OversizedPage, Page, PageRequest, Pagination};
