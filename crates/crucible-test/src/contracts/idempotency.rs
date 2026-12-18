use super::ContractViolation;
use crate::Observation;
use http::StatusCode;
use std::fmt::Debug;
use std::future::Future;
use std::sync::Arc;

/// One call of an operation with an idempotency token.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct IdempotentRequest<I> {
    pub token: String,
    pub input: I,
}

/// What another caller's use of a token must do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrossCaller {
    /// Crucible's `Idempotency`: a token is bound to its caller (issuer,
    /// subject and tenant), so another caller's use of the same token is a
    /// request of its own. It runs, and neither replays nor blocks the first.
    Isolated,
    /// A service that refuses a token another caller used, with a 4xx. The
    /// first caller's retries still replay.
    Refused,
}

/// What a retry gets after the first attempt failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfterFailure {
    /// The attempt failed before its point of no return (or abandoned it):
    /// the claim is released and the retry runs the operation again.
    Released,
    /// The attempt failed past its point of no return (`commit`): it may
    /// have taken effect, so the retry is refused as a conflict and does
    /// not run.
    Refused,
}

type Effects = Arc<dyn Fn() -> usize + Send + Sync>;
type Conflict = Arc<dyn Fn(&Observation) -> bool + Send + Sync>;

/// Checks an operation that takes an idempotency token against the
/// promises Crucible's `Idempotency` makes: a retry replays the first
/// success without running again, a token reused for a different request is
/// a conflict, a token is bound to its caller, and a failed attempt is
/// released or held as its point of no return says.
///
/// `call` makes one request as a caller: `Fn(C, IdempotentRequest<I>)`
/// returning `Result<O, Observation>`, with the refusal as the error. A
/// replay must equal the first success, so make `O` what a retry should
/// repeat (the output without per-request fields such as a request id).
///
/// Give it [`effects`](Self::effects), a count of what the operation did
/// (rows written, messages sent), and it also checks that a replay did not
/// run the operation and that a fresh request did.
#[derive(Clone)]
pub struct Idempotency<F> {
    call: F,
    effects: Option<Effects>,
    conflict: Conflict,
}

impl<F> Debug for Idempotency<F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Idempotency")
            .field("effects", &self.effects.is_some())
            .finish_non_exhaustive()
    }
}

const CONTRACT: &str = "idempotency";

impl<F> Idempotency<F> {
    pub fn new(call: F) -> Self {
        Self {
            call,
            effects: None,
            conflict: Arc::new(|observation| observation.status == StatusCode::CONFLICT),
        }
    }

    /// How many times the operation has taken effect so far.
    pub fn effects(mut self, count: impl Fn() -> usize + Send + Sync + 'static) -> Self {
        self.effects = Some(Arc::new(count));
        self
    }

    /// What counts as the conflict refusal. A 409 by default, as
    /// `FrameworkError::Conflict` or a modelled `ConflictException` answers.
    pub fn conflict_when(
        mut self,
        conflict: impl Fn(&Observation) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.conflict = Arc::new(conflict);
        self
    }

    fn count(&self) -> Option<usize> {
        self.effects.as_ref().map(|count| count())
    }

    async fn call<C, I, O, Fut>(&self, caller: &C, token: &str, input: &I) -> Result<O, Observation>
    where
        F: Fn(C, IdempotentRequest<I>) -> Fut,
        Fut: Future<Output = Result<O, Observation>>,
        C: Clone,
        I: Clone,
    {
        (self.call)(
            caller.clone(),
            IdempotentRequest {
                token: token.to_owned(),
                input: input.clone(),
            },
        )
        .await
    }

    /// The first request with `token` succeeds and takes effect; the same
    /// request again gets an equal success and takes no effect. Returns the
    /// first success.
    pub async fn replays<C, I, O, Fut>(
        &self,
        caller: &C,
        token: &str,
        input: &I,
    ) -> Result<O, ContractViolation>
    where
        F: Fn(C, IdempotentRequest<I>) -> Fut,
        Fut: Future<Output = Result<O, Observation>>,
        C: Clone,
        I: Clone,
        O: PartialEq + Debug,
    {
        let contract = format!("{CONTRACT}: replay");
        let before = self.count();
        let first = self.call(caller, token, input).await.map_err(|refusal| {
            ContractViolation::new(
                &contract,
                format!("the first request was refused: {refusal}"),
            )
        })?;
        let after_first = self.count();
        let mut problems = Vec::new();
        if let (Some(before), Some(after)) = (before, after_first)
            && after <= before
        {
            problems.push("the first request took no effect".to_owned());
        }
        match self.call(caller, token, input).await {
            Ok(retry) if retry != first => problems.push(format!(
                "the retry got a different success: {retry:?}, first {first:?}"
            )),
            Ok(_) => {}
            Err(refusal) => problems.push(format!("the retry was refused: {refusal}")),
        }
        if let (Some(after_first), Some(after_retry)) = (after_first, self.count())
            && after_retry != after_first
        {
            problems.push(format!(
                "the retry ran the operation again ({} more effects)",
                after_retry.saturating_sub(after_first)
            ));
        }
        ContractViolation::many(contract, problems).map(|()| first)
    }

    /// `token` used for `first`, then for a different `second`: the second
    /// is refused as a conflict and takes no effect.
    pub async fn conflicts_on_changed_input<C, I, O, Fut>(
        &self,
        caller: &C,
        token: &str,
        first: &I,
        second: &I,
    ) -> Result<(), ContractViolation>
    where
        F: Fn(C, IdempotentRequest<I>) -> Fut,
        Fut: Future<Output = Result<O, Observation>>,
        C: Clone,
        I: Clone,
        O: Debug,
    {
        let contract = format!("{CONTRACT}: same token, different request");
        self.call(caller, token, first).await.map_err(|refusal| {
            ContractViolation::new(
                &contract,
                format!("the first request was refused: {refusal}"),
            )
        })?;
        let before = self.count();
        let mut problems = Vec::new();
        match self.call(caller, token, second).await {
            Ok(output) => problems.push(format!("the different request succeeded: {output:?}")),
            Err(refusal) if (self.conflict)(&refusal) => {}
            Err(refusal) => problems.push(format!("refused, but not as a conflict: {refusal}")),
        }
        if let (Some(before), Some(after)) = (before, self.count())
            && after != before
        {
            problems.push("the different request took effect".to_owned());
        }
        ContractViolation::many(contract, problems)
    }

    /// `owner` uses `token`; then `other` (another subject, or the same
    /// subject in another tenant) uses the same token for the same request,
    /// and gets what `cross` says. `owner`'s retry still replays its own
    /// success, unchanged by `other`.
    pub async fn isolates_callers<C, I, O, Fut>(
        &self,
        owner: &C,
        other: &C,
        token: &str,
        input: &I,
        cross: CrossCaller,
    ) -> Result<(), ContractViolation>
    where
        F: Fn(C, IdempotentRequest<I>) -> Fut,
        Fut: Future<Output = Result<O, Observation>>,
        C: Clone,
        I: Clone,
        O: PartialEq + Debug,
    {
        let contract = format!("{CONTRACT}: tokens bound to their caller");
        let first = self.call(owner, token, input).await.map_err(|refusal| {
            ContractViolation::new(
                &contract,
                format!("the first caller was refused: {refusal}"),
            )
        })?;
        let mut problems = Vec::new();
        let before = self.count();
        let crossed = self.call(other, token, input).await;
        let after = self.count();
        let ran = before.zip(after).map(|(before, after)| after > before);
        match (cross, crossed) {
            (CrossCaller::Isolated, Ok(_)) => {
                if ran == Some(false) {
                    problems.push(
                        "the other caller was answered without running: it was served the first caller's success"
                            .to_owned(),
                    );
                }
            }
            (CrossCaller::Isolated, Err(refusal)) => problems.push(format!(
                "the other caller was refused ({refusal}): a token must not block another caller"
            )),
            (CrossCaller::Refused, Ok(output)) => problems.push(format!(
                "the other caller was served ({output:?}), not refused"
            )),
            (CrossCaller::Refused, Err(refusal)) => {
                if !refusal.is_refusal() {
                    problems.push(format!(
                        "the other caller failed instead of being refused: {refusal}"
                    ));
                }
                if ran == Some(true) {
                    problems.push("the other caller's refused request took effect".to_owned());
                }
            }
        }
        let before = self.count();
        match self.call(owner, token, input).await {
            Ok(retry) if retry != first => problems.push(format!(
                "the first caller's retry got a different success after the other's request: {retry:?}, first {first:?}"
            )),
            Ok(_) => {}
            Err(refusal) => problems.push(format!(
                "the first caller's retry was refused after the other's request: {refusal}"
            )),
        }
        if let (Some(before), Some(after)) = (before, self.count())
            && after != before
        {
            problems.push("the first caller's retry ran the operation again".to_owned());
        }
        ContractViolation::many(contract, problems)
    }

    /// The first request with `token` fails (the test arranges that, say by
    /// making a dependency refuse); `recover` then lets the operation
    /// succeed, and the retry gets what `expected` says.
    pub async fn settles_failure<C, I, O, Fut>(
        &self,
        caller: &C,
        token: &str,
        input: &I,
        expected: AfterFailure,
        recover: impl FnOnce(),
    ) -> Result<(), ContractViolation>
    where
        F: Fn(C, IdempotentRequest<I>) -> Fut,
        Fut: Future<Output = Result<O, Observation>>,
        C: Clone,
        I: Clone,
        O: Debug,
    {
        let contract = format!(
            "{CONTRACT}: retry after a failure {}",
            match expected {
                AfterFailure::Released => "before the point of no return",
                AfterFailure::Refused => "past the point of no return",
            }
        );
        if let Ok(output) = self.call(caller, token, input).await {
            return Err(ContractViolation::new(
                contract,
                format!("the first request was meant to fail, and succeeded: {output:?}"),
            ));
        }
        recover();
        let before = self.count();
        let retry = self.call(caller, token, input).await;
        let ran = before
            .zip(self.count())
            .map(|(before, after)| after > before);
        let mut problems = Vec::new();
        match (expected, retry) {
            (AfterFailure::Released, Ok(_)) => {
                if ran == Some(false) {
                    problems.push("the retry succeeded without running the operation".to_owned());
                }
            }
            (AfterFailure::Released, Err(refusal)) => problems.push(format!(
                "the retry was refused ({refusal}): the failed attempt's claim was not released"
            )),
            (AfterFailure::Refused, Ok(output)) => problems.push(format!(
                "the retry ran the operation again ({output:?}): an attempt that failed past its point of no return may have taken effect"
            )),
            (AfterFailure::Refused, Err(refusal)) => {
                if !(self.conflict)(&refusal) {
                    problems.push(format!("the retry was refused, but not as a conflict: {refusal}"));
                }
                if ran == Some(true) {
                    problems.push("the refused retry took effect".to_owned());
                }
            }
        }
        ContractViolation::many(contract, problems)
    }
}
