//! The pagination and idempotency contracts against in-memory services:
//! one that keeps every promise passes, and each flaw is caught.

use axum::http::StatusCode;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use crucible_auth::api_key_digest;
use crucible_test::Observation;
use crucible_test::contracts::{
    AfterFailure, CrossCaller, Idempotency, IdempotentRequest, OversizedPage, Page, PageRequest,
    Pagination,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// What the in-memory services answer: at once, with a value or a refusal.
type Answer<T> = std::future::Ready<Result<T, Observation>>;

fn refusal() -> Observation {
    Observation::new(StatusCode::BAD_REQUEST).with_error("ValidationError")
}

/// What a flawed listing gets wrong.
#[derive(Clone, Copy, Default)]
struct ListingFlaws {
    /// Tokens are plain offsets anyone can edit.
    unsealed: bool,
    /// A token opens for any caller.
    unbound: bool,
    /// The next page starts one item late.
    skips: bool,
    /// The next page starts one item early.
    repeats: bool,
    /// A page size above the maximum is served in full.
    unbounded: bool,
    /// A broken token is a 500, not a refusal.
    fails: bool,
}

/// A listing of 0..25 per caller, 10 to a page by default and at most 20,
/// with sealed tokens bound to the caller that expire after 60 seconds.
#[derive(Clone)]
struct Listing {
    flaws: ListingFlaws,
    now: Arc<AtomicU64>,
}

const SECRET: &str = "listing-secret";
const ITEMS: u32 = 25;
const MAX: u32 = 20;

impl Listing {
    fn new(flaws: ListingFlaws) -> Self {
        Self {
            flaws,
            now: Arc::new(AtomicU64::new(1_000)),
        }
    }

    fn seal(&self, offset: u32, caller: &str) -> String {
        if self.flaws.unsealed {
            return offset.to_string();
        }
        let payload =
            json!({ "o": offset, "c": caller, "e": self.now.load(Ordering::SeqCst) + 60 })
                .to_string();
        let mac = &api_key_digest(&format!("{SECRET}{payload}"))[..32];
        format!("{}.{mac}", URL_SAFE_NO_PAD.encode(payload))
    }

    fn open(&self, token: &str, caller: &str) -> Option<u32> {
        if self.flaws.unsealed {
            return token.parse().ok();
        }
        let (payload, mac) = token.split_once('.')?;
        let payload = String::from_utf8(URL_SAFE_NO_PAD.decode(payload).ok()?).ok()?;
        if api_key_digest(&format!("{SECRET}{payload}"))[..32] != *mac {
            return None;
        }
        let payload: Value = serde_json::from_str(&payload).ok()?;
        if !self.flaws.unbound && payload["c"] != caller {
            return None;
        }
        if payload["e"].as_u64()? <= self.now.load(Ordering::SeqCst) {
            return None;
        }
        u32::try_from(payload["o"].as_u64()?).ok()
    }

    fn page(&self, caller: &str, request: PageRequest) -> Result<Page<u32>, Observation> {
        let size = request.page_size.unwrap_or(10);
        if size == 0 || (size > MAX && !self.flaws.unbounded) {
            return Err(refusal());
        }
        let offset = match &request.token {
            None => 0,
            Some(token) => match self.open(token, caller) {
                Some(offset) => offset,
                None if self.flaws.fails => {
                    return Err(Observation::new(StatusCode::INTERNAL_SERVER_ERROR));
                }
                None => return Err(refusal()),
            },
        };
        let end = (offset + size).min(ITEMS);
        let items = (offset..end).collect();
        let next = (end < ITEMS).then(|| {
            let next = if self.flaws.skips {
                end + 1
            } else if self.flaws.repeats {
                end - 1
            } else {
                end
            };
            self.seal(next, caller)
        });
        Ok(Page::new(items, next))
    }

    fn pagination(&self) -> Pagination<impl Fn(String, PageRequest) -> Answer<Page<u32>> + use<>> {
        let listing = self.clone();
        Pagination::new(move |caller: String, request: PageRequest| {
            std::future::ready(listing.page(&caller, request))
        })
    }
}

fn alice() -> String {
    "alice".to_owned()
}

#[tokio::test]
async fn a_sound_listing_keeps_every_pagination_promise() {
    let listing = Listing::new(ListingFlaws::default());
    let pages = listing.pagination();
    let alice = alice();
    for size in [Some(1), Some(7), Some(10), Some(MAX), None] {
        pages
            .lists_exactly(&alice, size, 0..ITEMS, |item| *item)
            .await
            .unwrap();
    }
    assert_eq!(pages.walk(&alice, Some(10)).await.unwrap().len(), 3);
    pages
        .bounds_page_size(&alice, MAX, OversizedPage::Refused)
        .await
        .unwrap();
    pages
        .bounds_page_size(&alice, MAX, OversizedPage::RefusedOrClamped)
        .await
        .unwrap();
    pages.refuses_page_size(&alice, 0).await.unwrap();
    pages
        .refuses_tampered_tokens(&alice, Some(5))
        .await
        .unwrap();
    pages
        .binds_tokens_to_caller(&alice, &"bob".to_owned(), Some(5))
        .await
        .unwrap();
    // A token past its expiry.
    let token = pages.walk(&alice, Some(5)).await.unwrap()[0]
        .next_token
        .clone()
        .unwrap();
    listing.now.fetch_add(120, Ordering::SeqCst);
    pages
        .refuses_token(&alice, &token, "expired token")
        .await
        .unwrap();
}

#[tokio::test]
async fn skipped_and_repeated_items_are_named() {
    let alice = alice();
    let skips = Listing::new(ListingFlaws {
        skips: true,
        ..Default::default()
    });
    let error = skips
        .pagination()
        .lists_exactly(&alice, Some(10), 0..ITEMS, |i| *i)
        .await
        .unwrap_err();
    assert_eq!(
        error.problems,
        vec![
            "10 is never listed (skipped)",
            "21 is never listed (skipped)"
        ],
        "{error}"
    );
    let repeats = Listing::new(ListingFlaws {
        repeats: true,
        ..Default::default()
    });
    let error = repeats
        .pagination()
        .lists_exactly(&alice, Some(10), 0..ITEMS, |i| *i)
        .await
        .unwrap_err();
    assert!(
        error
            .problems
            .iter()
            .any(|p| p == "9 is listed 2 times, on pages [1, 2]"),
        "{error}"
    );
    // Expecting an item the listing does not hold is reported too.
    let sound = Listing::new(ListingFlaws::default()).pagination();
    let error = sound
        .lists_exactly(&alice, None, 0..=ITEMS, |i| *i)
        .await
        .unwrap_err();
    assert_eq!(
        error.problems,
        vec![format!("{ITEMS} is never listed (skipped)")]
    );
    let error = sound
        .lists_exactly(&alice, None, 1..ITEMS, |i| *i)
        .await
        .unwrap_err();
    assert_eq!(error.problems, vec!["0 is listed but not expected"]);
}

#[tokio::test]
async fn an_endless_or_oversized_walk_fails() {
    let alice = alice();
    let looping = Pagination::new(|_: String, request: PageRequest| {
        std::future::ready(Ok::<_, Observation>(Page::new(
            vec![1],
            Some(if request.token.is_some() { "b" } else { "a" }.to_owned()),
        )))
    });
    let error = looping.walk(&alice, None).await.unwrap_err();
    assert!(error.to_string().contains("the walk loops"), "{error}");
    let endless = Pagination::new(|_: String, request: PageRequest| {
        let next = request.token.map_or(0, |t| t.parse::<u64>().unwrap() + 1);
        std::future::ready(Ok::<_, Observation>(Page::new(
            vec![1],
            Some(next.to_string()),
        )))
    })
    .max_pages(50);
    let error = endless.walk(&alice, None).await.unwrap_err();
    assert!(
        error.to_string().contains("did not end within 50 pages"),
        "{error}"
    );
    let oversized = Pagination::new(|_: String, _: PageRequest| {
        std::future::ready(Ok::<_, Observation>(Page::new(vec![1, 2, 3], None)))
    });
    let error = oversized.walk(&alice, Some(2)).await.unwrap_err();
    assert!(
        error.to_string().contains("more than the 2 asked for"),
        "{error}"
    );
}

#[tokio::test]
async fn an_unbounded_page_size_is_caught_by_policy() {
    let alice = alice();
    let pages = Listing::new(ListingFlaws {
        unbounded: true,
        ..Default::default()
    })
    .pagination();
    let error = pages
        .bounds_page_size(&alice, MAX, OversizedPage::Refused)
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("was served (21 items), not refused"),
        "{error}"
    );
    let error = pages
        .bounds_page_size(&alice, MAX, OversizedPage::Clamped)
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("holds 21 items, more than 20"),
        "{error}"
    );
    let sound = Listing::new(ListingFlaws::default()).pagination();
    let error = sound
        .bounds_page_size(&alice, MAX, OversizedPage::Clamped)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("not clamped"), "{error}");
    let error = sound.refuses_page_size(&alice, 5).await.unwrap_err();
    assert!(
        error.to_string().contains("served (5 items), not refused"),
        "{error}"
    );
}

#[tokio::test]
async fn unsealed_unbound_and_failing_tokens_are_caught() {
    let alice = alice();
    let unsealed = Listing::new(ListingFlaws {
        unsealed: true,
        ..Default::default()
    })
    .pagination();
    let error = unsealed
        .refuses_tampered_tokens(&alice, Some(5))
        .await
        .unwrap_err();
    // "5" doubled is "55": an offset anyone could write, served.
    assert!(
        error
            .problems
            .iter()
            .any(|p| p.starts_with("doubled: served")),
        "{error}"
    );
    let unbound = Listing::new(ListingFlaws {
        unbound: true,
        ..Default::default()
    })
    .pagination();
    unbound
        .refuses_tampered_tokens(&alice, Some(5))
        .await
        .unwrap();
    let error = unbound
        .binds_tokens_to_caller(&alice, &"bob".to_owned(), Some(5))
        .await
        .unwrap_err();
    assert_eq!(
        error.problems,
        vec!["another caller presenting it: served a page of 5 items"],
        "{error}"
    );
    let fails = Listing::new(ListingFlaws {
        fails: true,
        ..Default::default()
    })
    .pagination();
    let error = fails
        .refuses_tampered_tokens(&alice, Some(5))
        .await
        .unwrap_err();
    assert!(
        error
            .problems
            .iter()
            .all(|p| p.contains("failed instead of being refused: 500")),
        "{error}"
    );
    // One page is too few to test a token, whether the listing ends with no
    // token or an empty one: an empty token ends pagination, as on clients.
    for last in [None, Some(String::new())] {
        let single = Pagination::new(move |_: String, _: PageRequest| -> Answer<Page<u32>> {
            std::future::ready(Ok(Page::new(vec![1], last.clone())))
        });
        let error = single
            .refuses_tampered_tokens(&alice, None)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("fits one page"), "{error}");
        let error = single
            .binds_tokens_to_caller(&alice, &"bob".to_owned(), None)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("fits one page"), "{error}");
    }
    // A first page refused is reported as such.
    let sound = Listing::new(ListingFlaws::default()).pagination();
    let error = sound
        .refuses_tampered_tokens(&alice, Some(MAX + 5))
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("the first page was refused"),
        "{error}"
    );
    let error = sound.binds_tokens_to_caller(&alice, &alice, None).await;
    assert!(error.is_err(), "the same caller is not another caller");
}

/// What a flawed idempotent operation gets wrong.
#[derive(Clone, Copy, Default)]
struct OrderFlaws {
    /// Tokens are keyed without the caller.
    unbound: bool,
    /// A token reused for a different input replays the first output.
    unfingerprinted: bool,
    /// A retry runs the operation again.
    reruns: bool,
    /// A failure before the point of no return keeps the claim.
    sticky: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Failure {
    None,
    BeforeCommit,
    AfterCommit,
}

enum Record {
    Done { fingerprint: String, output: Order },
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Order {
    number: usize,
    item: String,
}

/// Places orders, claiming each token for (caller, token) as Crucible's
/// `Idempotency` does.
#[derive(Clone)]
struct Orders {
    flaws: OrderFlaws,
    records: Arc<Mutex<HashMap<(String, String), Record>>>,
    effects: Arc<AtomicUsize>,
    fail: Arc<Mutex<Failure>>,
}

fn conflict() -> Observation {
    Observation::new(StatusCode::CONFLICT).with_error("ConflictException")
}

impl Orders {
    fn new(flaws: OrderFlaws) -> Self {
        Self {
            flaws,
            records: Arc::default(),
            effects: Arc::default(),
            fail: Arc::new(Mutex::new(Failure::None)),
        }
    }

    fn place(
        &self,
        caller: &str,
        request: IdempotentRequest<String>,
    ) -> Result<Order, Observation> {
        let key = (
            if self.flaws.unbound {
                String::new()
            } else {
                caller.to_owned()
            },
            request.token.clone(),
        );
        let fingerprint = request.input.clone();
        let mut records = self.records.lock().unwrap();
        match records.get(&key) {
            Some(Record::Done {
                fingerprint: first,
                output,
            }) => {
                if *first != fingerprint && !self.flaws.unfingerprinted {
                    return Err(conflict());
                }
                if !self.flaws.reruns {
                    return Ok(output.clone());
                }
            }
            Some(Record::Failed) => return Err(conflict()),
            None => {}
        }
        let failure = std::mem::replace(&mut *self.fail.lock().unwrap(), Failure::None);
        match failure {
            Failure::BeforeCommit => {
                if self.flaws.sticky {
                    records.insert(key, Record::Failed);
                }
                return Err(Observation::new(StatusCode::SERVICE_UNAVAILABLE));
            }
            Failure::AfterCommit => {
                self.effects.fetch_add(1, Ordering::SeqCst);
                records.insert(key, Record::Failed);
                return Err(Observation::new(StatusCode::BAD_GATEWAY));
            }
            Failure::None => {}
        }
        let number = self.effects.fetch_add(1, Ordering::SeqCst) + 1;
        let output = Order {
            number,
            item: request.input,
        };
        records.insert(
            key,
            Record::Done {
                fingerprint,
                output: output.clone(),
            },
        );
        Ok(output)
    }

    fn fail_next(&self, failure: Failure) {
        *self.fail.lock().unwrap() = failure;
    }

    fn contract(
        &self,
    ) -> Idempotency<impl Fn(String, IdempotentRequest<String>) -> Answer<Order> + use<>> {
        let orders = self.clone();
        let effects = Arc::clone(&self.effects);
        Idempotency::new(move |caller: String, request: IdempotentRequest<String>| {
            std::future::ready(orders.place(&caller, request))
        })
        .effects(move || effects.load(Ordering::SeqCst))
    }
}

fn book(title: &str) -> String {
    title.to_owned()
}

#[tokio::test]
async fn a_sound_operation_keeps_every_idempotency_promise() {
    let orders = Orders::new(OrderFlaws::default());
    let contract = orders.contract();
    let (alice, bob) = (alice(), "bob".to_owned());
    let first = contract
        .replays(&alice, "t-1", &book("Dune"))
        .await
        .unwrap();
    assert_eq!(first.item, "Dune");
    contract
        .conflicts_on_changed_input(&alice, "t-2", &book("Dune"), &book("Emma"))
        .await
        .unwrap();
    contract
        .isolates_callers(&alice, &bob, "t-3", &book("Dune"), CrossCaller::Isolated)
        .await
        .unwrap();
    orders.fail_next(Failure::BeforeCommit);
    contract
        .settles_failure(&alice, "t-4", &book("Dune"), AfterFailure::Released, || {})
        .await
        .unwrap();
    orders.fail_next(Failure::AfterCommit);
    contract
        .settles_failure(&alice, "t-5", &book("Dune"), AfterFailure::Refused, || {})
        .await
        .unwrap();
}

#[tokio::test]
async fn each_idempotency_flaw_is_caught() {
    let (alice, bob) = (alice(), "bob".to_owned());

    let reruns = Orders::new(OrderFlaws {
        reruns: true,
        ..Default::default()
    })
    .contract();
    let error = reruns
        .replays(&alice, "t", &book("Dune"))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("different success"), "{error}");
    assert!(
        error.to_string().contains("ran the operation again"),
        "{error}"
    );

    let unfingerprinted = Orders::new(OrderFlaws {
        unfingerprinted: true,
        ..Default::default()
    })
    .contract();
    let error = unfingerprinted
        .conflicts_on_changed_input(&alice, "t", &book("Dune"), &book("Emma"))
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("the different request succeeded"),
        "{error}"
    );

    let unbound = Orders::new(OrderFlaws {
        unbound: true,
        ..Default::default()
    })
    .contract();
    let error = unbound
        .isolates_callers(&alice, &bob, "t", &book("Dune"), CrossCaller::Isolated)
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("served the first caller's success"),
        "{error}"
    );
    let error = unbound
        .isolates_callers(&alice, &bob, "u", &book("Dune"), CrossCaller::Refused)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("not refused"), "{error}");

    let sticky = Orders::new(OrderFlaws {
        sticky: true,
        ..Default::default()
    });
    sticky.fail_next(Failure::BeforeCommit);
    let error = sticky
        .contract()
        .settles_failure(&alice, "t", &book("Dune"), AfterFailure::Released, || {})
        .await
        .unwrap_err();
    assert!(error.to_string().contains("was not released"), "{error}");

    // A sound operation, held to the wrong expectation, fails it.
    let sound = Orders::new(OrderFlaws::default());
    sound.fail_next(Failure::BeforeCommit);
    let error = sound
        .contract()
        .settles_failure(&alice, "t", &book("Dune"), AfterFailure::Refused, || {})
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("ran the operation again"),
        "{error}"
    );
    let error = sound
        .contract()
        .settles_failure(
            &alice,
            "never-fails",
            &book("Dune"),
            AfterFailure::Released,
            || {},
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("meant to fail"), "{error}");
    let error = sound
        .contract()
        .isolates_callers(&alice, &bob, "v", &book("Dune"), CrossCaller::Refused)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("not refused"), "{error}");
}

#[tokio::test]
async fn recover_runs_between_the_attempts_and_conflicts_are_configurable() {
    let orders = Orders::new(OrderFlaws::default());
    orders.fail_next(Failure::BeforeCommit);
    let recovered = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&recovered);
    orders
        .contract()
        .settles_failure(
            &alice(),
            "t",
            &book("Dune"),
            AfterFailure::Released,
            move || {
                seen.fetch_add(1, Ordering::SeqCst);
            },
        )
        .await
        .unwrap();
    assert_eq!(recovered.load(Ordering::SeqCst), 1);
    // A service whose conflict is a 422 says so.
    let strict = orders
        .contract()
        .conflict_when(|o| o.status == StatusCode::UNPROCESSABLE_ENTITY);
    let error = strict
        .conflicts_on_changed_input(&alice(), "c", &book("Dune"), &book("Emma"))
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("not as a conflict: 409 ConflictException"),
        "{error}"
    );
}
