use super::ContractViolation;
use crate::Observation;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt::Debug;
use std::future::Future;

/// One page request: the token to resume from (none for the first page)
/// and the page size to ask for (none for the service's default).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct PageRequest {
    pub token: Option<String>,
    pub page_size: Option<u32>,
}

/// One page as the service answered it.
#[derive(Clone, Debug, PartialEq)]
pub struct Page<T> {
    pub items: Vec<T>,
    /// The token for the next page; none (or empty) on the last.
    pub next_token: Option<String>,
}

impl<T> Page<T> {
    pub fn new(items: Vec<T>, next_token: Option<String>) -> Self {
        Self { items, next_token }
    }
}

/// What a service does with a page size above its maximum.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OversizedPage {
    /// Refuses the request with a 4xx, as a modelled `range` on the page
    /// size makes a Crucible service do.
    Refused,
    /// Serves at most the maximum.
    Clamped,
    /// Either is acceptable.
    RefusedOrClamped,
}

/// Checks a paginated listing against the promises Crucible's sealed page
/// tokens make (`PageTokens`): the walk ends, visits every item once, keeps
/// to the page size, and a token opens only for the caller and listing it
/// was issued for, unaltered.
///
/// `fetch` asks the service for one page as a caller: `Fn(C, PageRequest)`
/// returning `Result<Page<T>, Observation>`, with the refusal as the error.
/// The caller type `C` is the test's own (a token, a client, a principal).
#[derive(Clone, Debug)]
pub struct Pagination<F> {
    fetch: F,
    max_pages: usize,
}

const CONTRACT: &str = "pagination";

impl<F> Pagination<F> {
    pub fn new(fetch: F) -> Self {
        Self {
            fetch,
            max_pages: 10_000,
        }
    }

    /// The most pages a walk may take before it counts as endless
    /// (10,000 by default).
    pub fn max_pages(mut self, pages: usize) -> Self {
        self.max_pages = pages;
        self
    }

    async fn page<C, T, Fut>(
        &self,
        caller: &C,
        token: Option<String>,
        page_size: Option<u32>,
    ) -> Result<Page<T>, Observation>
    where
        F: Fn(C, PageRequest) -> Fut,
        Fut: Future<Output = Result<Page<T>, Observation>>,
        C: Clone,
    {
        (self.fetch)(caller.clone(), PageRequest { token, page_size }).await
    }

    /// Every page of the listing as `caller`, from the first until one has
    /// no next token. Fails when a page is refused, holds more items than
    /// asked for, or hands back a token already seen (the walk would loop,
    /// or a client would stop early), or when the walk runs past
    /// [`max_pages`](Self::max_pages).
    pub async fn walk<C, T, Fut>(
        &self,
        caller: &C,
        page_size: Option<u32>,
    ) -> Result<Vec<Page<T>>, ContractViolation>
    where
        F: Fn(C, PageRequest) -> Fut,
        Fut: Future<Output = Result<Page<T>, Observation>>,
        C: Clone,
    {
        let mut pages = Vec::new();
        let mut token: Option<String> = None;
        let mut seen = HashSet::new();
        loop {
            if pages.len() >= self.max_pages {
                return Err(ContractViolation::new(
                    CONTRACT,
                    format!("the listing did not end within {} pages", self.max_pages),
                ));
            }
            let number = pages.len() + 1;
            let page = self
                .page(caller, token.clone(), page_size)
                .await
                .map_err(|refusal| {
                    ContractViolation::new(
                        CONTRACT,
                        format!("page {number} was refused: {refusal}"),
                    )
                })?;
            if let Some(size) = page_size
                && page.items.len() > size as usize
            {
                return Err(ContractViolation::new(
                    CONTRACT,
                    format!(
                        "page {number} holds {} items, more than the {size} asked for",
                        page.items.len()
                    ),
                ));
            }
            let next = page.next_token.clone().filter(|next| !next.is_empty());
            pages.push(page);
            let Some(next) = next else {
                return Ok(pages);
            };
            if !seen.insert(next.clone()) {
                return Err(ContractViolation::new(
                    CONTRACT,
                    format!(
                        "page {number} hands back a token an earlier page did: the walk loops (a client stops there and misses the rest)"
                    ),
                ));
            }
            token = Some(next);
        }
    }

    /// The whole listing as `caller` holds exactly `expected`, each once,
    /// in pages of `page_size`: no item skipped, repeated across pages, or
    /// unexpected. `key` identifies an item.
    pub async fn lists_exactly<C, T, K, Fut>(
        &self,
        caller: &C,
        page_size: Option<u32>,
        expected: impl IntoIterator<Item = K>,
        key: impl Fn(&T) -> K,
    ) -> Result<(), ContractViolation>
    where
        F: Fn(C, PageRequest) -> Fut,
        Fut: Future<Output = Result<Page<T>, Observation>>,
        C: Clone,
        K: Ord + Debug,
    {
        let pages = self.walk(caller, page_size).await?;
        let mut found: BTreeMap<K, Vec<usize>> = BTreeMap::new();
        for (number, page) in pages.iter().enumerate() {
            for item in &page.items {
                found.entry(key(item)).or_default().push(number + 1);
            }
        }
        let mut problems = Vec::new();
        for (item, on) in &found {
            if on.len() > 1 {
                problems.push(format!(
                    "{item:?} is listed {} times, on pages {on:?}",
                    on.len()
                ));
            }
        }
        let mut expected: BTreeSet<K> = expected.into_iter().collect();
        for item in found.keys() {
            if !expected.remove(item) {
                problems.push(format!("{item:?} is listed but not expected"));
            }
        }
        for item in &expected {
            problems.push(format!("{item:?} is never listed (skipped)"));
        }
        ContractViolation::many(
            format!("{CONTRACT}: listing in pages of {}", describe(page_size)),
            problems,
        )
    }

    /// A page size of `max` is served with at most `max` items, and one
    /// above it is refused with a 4xx or clamped, as `oversized` allows.
    pub async fn bounds_page_size<C, T, Fut>(
        &self,
        caller: &C,
        max: u32,
        oversized: OversizedPage,
    ) -> Result<(), ContractViolation>
    where
        F: Fn(C, PageRequest) -> Fut,
        Fut: Future<Output = Result<Page<T>, Observation>>,
        C: Clone,
    {
        let contract = format!("{CONTRACT}: page size at most {max}");
        let mut problems = Vec::new();
        match self.page(caller, None, Some(max)).await {
            Ok(page) if page.items.len() > max as usize => {
                problems.push(format!("a page of {max} holds {} items", page.items.len()))
            }
            Ok(_) => {}
            Err(refusal) => problems.push(format!(
                "the largest page size, {max}, was refused: {refusal}"
            )),
        }
        let above = max.saturating_add(1);
        match (self.page(caller, None, Some(above)).await, oversized) {
            (Ok(page), OversizedPage::Clamped | OversizedPage::RefusedOrClamped) => {
                if page.items.len() > max as usize {
                    problems.push(format!(
                        "a page of {above} holds {} items, more than {max}",
                        page.items.len()
                    ));
                }
            }
            (Ok(page), OversizedPage::Refused) => problems.push(format!(
                "a page size of {above} was served ({} items), not refused",
                page.items.len()
            )),
            (Err(refusal), OversizedPage::Refused | OversizedPage::RefusedOrClamped) => {
                if !refusal.is_refusal() {
                    problems.push(format!(
                        "a page size of {above} failed instead of being refused: {refusal}"
                    ));
                }
            }
            (Err(refusal), OversizedPage::Clamped) => problems.push(format!(
                "a page size of {above} was refused ({refusal}), not clamped"
            )),
        }
        ContractViolation::many(contract, problems)
    }

    /// A page size of `size` (zero, say) is refused with a 4xx.
    pub async fn refuses_page_size<C, T, Fut>(
        &self,
        caller: &C,
        size: u32,
    ) -> Result<(), ContractViolation>
    where
        F: Fn(C, PageRequest) -> Fut,
        Fut: Future<Output = Result<Page<T>, Observation>>,
        C: Clone,
    {
        let contract = format!("{CONTRACT}: page size {size}");
        match self.page(caller, None, Some(size)).await {
            Ok(page) => Err(ContractViolation::new(
                contract,
                format!("served ({} items), not refused", page.items.len()),
            )),
            Err(refusal) if refusal.is_refusal() => Ok(()),
            Err(refusal) => Err(ContractViolation::new(
                contract,
                format!("failed instead of being refused: {refusal}"),
            )),
        }
    }

    /// `token` is refused with a 4xx when `caller` presents it: one that
    /// expired, one issued for another listing or filter, one sealed under
    /// a retired key. `why` names it in the failure.
    pub async fn refuses_token<C, T, Fut>(
        &self,
        caller: &C,
        token: &str,
        why: &str,
    ) -> Result<(), ContractViolation>
    where
        F: Fn(C, PageRequest) -> Fut,
        Fut: Future<Output = Result<Page<T>, Observation>>,
        C: Clone,
    {
        let contract = format!("{CONTRACT}: {why}");
        refused(self.page(caller, Some(token.to_owned()), None).await)
            .map_err(|problem| ContractViolation::new(contract, problem))
    }

    /// The listing as `caller` has a second page, and its token is opaque
    /// and sealed: every alteration of it (a changed character, truncated,
    /// extended, doubled, reversed, replaced, too long) is refused
    /// with a 4xx, never served and never a 5xx.
    pub async fn refuses_tampered_tokens<C, T, Fut>(
        &self,
        caller: &C,
        page_size: Option<u32>,
    ) -> Result<(), ContractViolation>
    where
        F: Fn(C, PageRequest) -> Fut,
        Fut: Future<Output = Result<Page<T>, Observation>>,
        C: Clone,
    {
        let contract = format!("{CONTRACT}: tampered tokens");
        let token = self.second_page_token(caller, page_size, &contract).await?;
        let mut problems = Vec::new();
        for (what, variant) in tampered(&token) {
            if variant == token {
                continue;
            }
            if let Err(problem) = refused(self.page(caller, Some(variant), page_size).await) {
                problems.push(format!("{what}: {problem}"));
            }
        }
        // The real token still opens: the variants were refused for what
        // changed, not because the listing refuses everything.
        if let Err(refusal) = self.page(caller, Some(token), page_size).await {
            problems.push(format!("the unaltered token was refused too: {refusal}"));
        }
        ContractViolation::many(contract, problems)
    }

    /// A token `owner` was issued is refused with a 4xx for `intruder`
    /// (another subject, another tenant), and still opens for `owner`.
    pub async fn binds_tokens_to_caller<C, T, Fut>(
        &self,
        owner: &C,
        intruder: &C,
        page_size: Option<u32>,
    ) -> Result<(), ContractViolation>
    where
        F: Fn(C, PageRequest) -> Fut,
        Fut: Future<Output = Result<Page<T>, Observation>>,
        C: Clone,
    {
        let contract = format!("{CONTRACT}: tokens bound to their caller");
        let token = self.second_page_token(owner, page_size, &contract).await?;
        let mut problems = Vec::new();
        if let Err(problem) = refused(self.page(intruder, Some(token.clone()), page_size).await) {
            problems.push(format!("another caller presenting it: {problem}"));
        }
        if let Err(refusal) = self.page(owner, Some(token), page_size).await {
            problems.push(format!("its own caller was refused afterwards: {refusal}"));
        }
        ContractViolation::many(contract, problems)
    }

    async fn second_page_token<C, T, Fut>(
        &self,
        caller: &C,
        page_size: Option<u32>,
        contract: &str,
    ) -> Result<String, ContractViolation>
    where
        F: Fn(C, PageRequest) -> Fut,
        Fut: Future<Output = Result<Page<T>, Observation>>,
        C: Clone,
    {
        let first = self
            .page(caller, None, page_size)
            .await
            .map_err(|refusal| {
                ContractViolation::new(contract, format!("the first page was refused: {refusal}"))
            })?;
        first.next_token.filter(|token| !token.is_empty()).ok_or_else(|| {
            ContractViolation::new(
                contract,
                format!(
                    "the listing fits one page of {}: give the caller more items, or a smaller page size",
                    describe(page_size)
                ),
            )
        })
    }
}

/// A refusal is right; a page or a 5xx is not.
fn refused<T>(answer: Result<Page<T>, Observation>) -> Result<(), String> {
    match answer {
        Ok(page) => Err(format!("served a page of {} items", page.items.len())),
        Err(refusal) if refusal.is_refusal() => Ok(()),
        Err(refusal) => Err(format!("failed instead of being refused: {refusal}")),
    }
}

/// Alterations of a valid token, each named. All stay printable ASCII
/// without spaces, so an adapter that puts the token in a query string
/// carries each one as it is; an empty token is left out, since a service
/// may read it as no token at all.
fn tampered(token: &str) -> Vec<(&'static str, String)> {
    let flip = |c: char| if c == 'A' { 'B' } else { 'A' };
    let mut chars: Vec<char> = token.chars().collect();
    let mut first = chars.clone();
    if let Some(c) = first.first_mut() {
        *c = flip(*c);
    }
    let mut middle = chars.clone();
    let half = middle.len() / 2;
    if let Some(c) = middle.get_mut(half) {
        *c = flip(*c);
    }
    if let Some(c) = chars.last_mut() {
        *c = flip(*c);
    }
    let last: String = chars.into_iter().collect();
    vec![
        ("first character changed", first.into_iter().collect()),
        ("middle character changed", middle.into_iter().collect()),
        ("last character changed", last),
        ("truncated to half", token.chars().take(half).collect()),
        ("last character dropped", {
            let mut shorter = token.to_owned();
            shorter.pop();
            shorter
        }),
        ("extended by one character", format!("{token}A")),
        ("doubled", format!("{token}{token}")),
        ("reversed", token.chars().rev().collect()),
        ("not a token", "not-a-page-token".into()),
        ("far too long", "A".repeat((token.len() * 4).max(8192))),
    ]
}

fn describe(page_size: Option<u32>) -> String {
    page_size.map_or("the default size".into(), |size| size.to_string())
}
