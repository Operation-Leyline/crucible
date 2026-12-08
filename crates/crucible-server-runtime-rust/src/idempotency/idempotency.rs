use std::sync::Arc;
#[cfg(not(target_arch = "wasm32"))]
use std::time::Instant;
use std::time::{Duration, SystemTime};

use serde_json::Value;

use super::attempt::{Attempt, ClaimConfig, Clock, HeldClaim, RefusalFactory, after, bounded};
use super::store_unavailable::StoreUnavailable;
use super::stored_response::Recorded;
use super::{Claim, Fingerprint, IdempotencyKey, IdempotencyRefusal, IdempotencyStore};
use crate::caller_binding::CallerBinding;
use crate::operation::OperationInfo;
use crate::{
    Context, DecodedJob, Hook, Interceptor, MaybeSendSync, OperationJob, Outcome, Prepare, Result,
};

/// How long a completed request's response is replayed: the API standard
/// asks for at least the lesser of 8 hours and the resource's lifetime plus
/// an hour; a day covers a client retrying across a working day.
const DEFAULT_RETENTION: Duration = Duration::from_secs(24 * 60 * 60);

/// How long a claim stays in flight when its request never settles it (the
/// process stopped, or a dropped request's settlement failed): Lambda's longest
/// invocation, so no attempt still running loses its claim to a retry.
const DEFAULT_LEASE: Duration = Duration::from_secs(15 * 60);

/// Past a request's deadline the framework has stopped its operation; this
/// leaves the after phases time to settle the claim before it lapses.
#[cfg(not(target_arch = "wasm32"))]
const DEADLINE_GRACE: Duration = Duration::from_secs(60);

/// The largest response an idempotency record keeps by default: well under
/// DynamoDB's 400 KB item limit, with room for the record's other fields.
const DEFAULT_MAX_STORED: usize = 256 * 1024;

/// How long one store call may take before it counts as an outage: well
/// above a database's ordinary latency, well below a request's patience.
const DEFAULT_STORE_TIMEOUT: Duration = Duration::from_secs(5);

/// The longest token accepted. SDKs send a UUID (36 characters); a longer
/// token only costs storage and log space.
const MAX_TOKEN: usize = 256;

#[cfg(not(target_arch = "wasm32"))]
type AttemptIdGenerator = Arc<dyn Fn() -> String + Send + Sync>;

#[cfg(target_arch = "wasm32")]
type AttemptIdGenerator = Arc<dyn Fn() -> String>;

/// Server-side idempotency for every operation with an idempotency token
/// (see the [module docs](super)): it requires the token, claims it in the
/// service's [`IdempotencyStore`] before the operation runs, answers a retry
/// with the first success, refuses a reused token whose input differs or
/// whose first request is still running, and releases the claim when the
/// operation fails before its point of no return ([`super::commit`]).
///
/// An `Interceptor`: it reads the decoded input, so the fingerprint is the
/// same whichever protocol or binding carried it. Operations without a token
/// pass through untouched. Register it before interceptors that should not
/// run for a replay or a refused duplicate, such as ones with side effects.
pub struct Idempotency {
    store: Arc<dyn IdempotencyStore>,
    caller: CallerBinding,
    refusal: RefusalFactory,
    retention: Duration,
    lease: Duration,
    max_stored: usize,
    store_timeout: Duration,
    #[cfg(target_arch = "wasm32")]
    store_timeout_configured: bool,
    required: bool,
    clock: Option<Clock>,
    attempt_id: Option<AttemptIdGenerator>,
}

impl Idempotency {
    /// Claims tokens in `store`. `caller` names who is asking, from the
    /// request context, so one caller's token never replays or blocks
    /// another's. The name must carry everything that scopes what the
    /// caller may see and is not in the operation's input (the principal's
    /// issuer, subject and tenant), encoded unambiguously (a JSON array, as
    /// `crucible_auth::Principal::caller_binding` writes): two callers whose
    /// names encode alike share one binding.
    ///
    /// `None` names no one. A request it is returned for is refused as the
    /// service's internal error, unless [`allow_anonymous`](Self::allow_anonymous)
    /// lets it share the anonymous binding; on an operation that requires
    /// authentication it is refused regardless, since its caller was
    /// authenticated and the closure missed them.
    pub fn new(
        store: impl IdempotencyStore,
        caller: impl Fn(&Context) -> Option<String> + MaybeSendSync + 'static,
    ) -> Self {
        Self {
            store: Arc::new(store),
            caller: CallerBinding::new(caller),
            refusal: Arc::new(IdempotencyRefusal::default_error),
            retention: DEFAULT_RETENTION,
            lease: DEFAULT_LEASE,
            max_stored: DEFAULT_MAX_STORED,
            store_timeout: DEFAULT_STORE_TIMEOUT,
            #[cfg(target_arch = "wasm32")]
            store_timeout_configured: false,
            required: true,
            #[cfg(not(target_arch = "wasm32"))]
            clock: Some(Arc::new(SystemTime::now)),
            #[cfg(target_arch = "wasm32")]
            clock: None,
            #[cfg(not(target_arch = "wasm32"))]
            attempt_id: Some(Arc::new(|| uuid::Uuid::new_v4().to_string())),
            #[cfg(target_arch = "wasm32")]
            attempt_id: None,
        }
    }

    /// Lets every request the caller binding names no one for share one
    /// anonymous binding, on operations that admit anonymous callers
    /// (`@optionalAuth`, or no authentication): any anonymous caller's
    /// retry replays any other's success. Without it `build` refuses an
    /// operation in scope that admits anonymous callers, since its
    /// anonymous requests would be refused.
    pub fn allow_anonymous(mut self) -> Self {
        self.caller.allow_anonymous();
        self
    }

    /// How long a completed request's output answers its retries, and how
    /// long a failure past its point of no return, or a success whose
    /// response could not be stored, is refused. 24 hours by default.
    pub fn retention(mut self, retention: Duration) -> Self {
        self.retention = retention;
        self
    }

    /// How long a claim stays in flight when nothing settles it: a process
    /// that stopped, or a dropped request whose background settlement could
    /// not reach the store. A retry is refused
    /// as in flight until then. 15 minutes by default, and never past the
    /// request's deadline plus a minute, since the framework stops the
    /// operation at its deadline. Set it above the longest an operation
    /// runs: an operation that outlives its claim is stopped at its
    /// [`commit`](super::commit), but a write it made before that may be
    /// made again by a retry.
    pub fn lease(mut self, lease: Duration) -> Self {
        self.lease = lease;
        self
    }

    /// The largest response a record keeps, in bytes of its JSON form;
    /// 256 KiB by default. A larger success is not stored: the record notes
    /// the success without it for the retention, so a retry is refused as
    /// [`IdempotencyRefusal::Unreplayable`] rather than run again, and the
    /// service log says why.
    pub fn max_stored_response(mut self, bytes: usize) -> Self {
        self.max_stored = bytes;
        self
    }

    /// How long one store call may take on native targets; 5 seconds by
    /// default. Past it the call counts as failed: a claim is the service's
    /// internal error (and its record, should the write have landed, is
    /// released in the background), and a settlement after the operation is
    /// logged and falls back as a failed write does. It bounds the after phases
    /// too, which run outside the request's deadline.
    ///
    /// On `wasm32`, the runtime has no built-in timer, so [`Builder::build`](crate::Builder::build)
    /// refuses an explicit `store_timeout` rather than silently ignoring it;
    /// enforce store call timeouts inside your [`IdempotencyStore`]
    /// implementation instead.
    pub fn store_timeout(mut self, timeout: Duration) -> Self {
        self.store_timeout = timeout;
        #[cfg(target_arch = "wasm32")]
        {
            self.store_timeout_configured = true;
        }
        self
    }

    /// Lets a request without a token run, unprotected, rather than
    /// refusing it. The API standard asks services that implement
    /// idempotency to require the token, and generated SDKs always send one.
    pub fn optional_tokens(mut self) -> Self {
        self.required = false;
        self
    }

    /// How a refusal is answered. By default it is
    /// [`IdempotencyRefusal::default_error`]: the service's validation
    /// error naming the token member for a missing or malformed token, and
    /// a 409 `ConflictException` otherwise. A service with errors of its own
    /// (a `ConflictException` with a `reason`) builds them here; the error
    /// must be declared by the operation or the service.
    pub fn refusal_factory(
        mut self,
        factory: impl Fn(IdempotencyRefusal) -> crate::Error + MaybeSendSync + 'static,
    ) -> Self {
        self.refusal = Arc::new(factory);
        self
    }

    /// The clock claims and records expire by, for deterministic tests and
    /// `wasm32` hosts (where `SystemTime::now()` is unavailable).
    pub fn clock(mut self, clock: impl Fn() -> SystemTime + MaybeSendSync + 'static) -> Self {
        self.clock = Some(Arc::new(clock));
        self
    }

    /// Generates the globally unique ownership token for each idempotency claim
    /// attempt. Defaults to a random UUID v4 on native targets.
    ///
    /// Required on `wasm32`, where no OS CSPRNG is bundled: wire it to the
    /// host's CSPRNG (for example Web Crypto `crypto.randomUUID()`). Using a
    /// non-unique or per-isolate counter would let a stale attempt in one
    /// isolate overwrite or release another isolate's in-flight claim.
    pub fn attempt_id_generator(
        mut self,
        generator: impl Fn() -> String + MaybeSendSync + 'static,
    ) -> Self {
        self.attempt_id = Some(Arc::new(generator));
        self
    }

    /// How long this request's claim stays in flight unsettled.
    fn lease_for(&self, context: &Context) -> Duration {
        let lease = self.lease.min(self.retention);
        #[cfg(not(target_arch = "wasm32"))]
        {
            match context.deadline() {
                Some(deadline) => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    lease.min(remaining.saturating_add(DEADLINE_GRACE))
                }
                None => lease,
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = context;
            lease
        }
    }

    async fn claim(
        &self,
        job: &mut DecodedJob<'_>,
        key: IdempotencyKey,
        fingerprint: Fingerprint,
    ) -> Result<()> {
        let clock = self
            .clock
            .as_ref()
            .ok_or_else(|| crate::Error::internal("Idempotency requires a configured clock"))?
            .clone();
        let now = clock();
        let api_version = job.service().version;
        let lease = self.lease_for(job.context());
        let expires = after(now, lease);
        let attempt_id = self.attempt_id.as_ref().ok_or_else(|| {
            crate::Error::internal("Idempotency requires a configured attempt_id_generator")
        })?();
        if attempt_id.is_empty() {
            return Err(crate::Error::internal(
                "Idempotency attempt_id_generator returned an empty attempt id",
            ));
        }
        // Made before the store is asked, so a claim whose call fails, times
        // out or is dropped with the request is released by its drop guard:
        // the write may have landed.
        let held = Arc::new(HeldClaim::new(
            ClaimConfig {
                store: self.store.clone(),
                retention: self.retention,
                max_stored: self.max_stored,
                timeout: self.store_timeout,
                lease,
                refusal: self.refusal.clone(),
                clock,
            },
            key,
            attempt_id,
            api_version,
        ));
        let claim = bounded(
            self.store_timeout,
            self.store
                .claim(held.key(), &fingerprint, held.attempt(), now, expires),
        )
        .await
        .map_err(StoreUnavailable::error)?;
        if claim == Claim::Fresh {
            job.context().set_attribute(Attempt { claim: Some(held) });
            return Ok(());
        }
        held.disown();
        match claim {
            Claim::Replay {
                fingerprint: earlier,
                response,
            } if earlier == fingerprint => {
                let (output, authorization) = match response.read(api_version) {
                    Recorded::Output {
                        output,
                        authorization,
                    } => (output, authorization),
                    Recorded::Failed => {
                        return Err((self.refusal)(IdempotencyRefusal::Failed));
                    }
                    // A response not kept, or written before a deploy that
                    // changed the operation's response, cannot be replayed
                    // faithfully; the caller is told so rather than given a
                    // 500.
                    Recorded::Unkept | Recorded::Unreadable => {
                        return Err((self.refusal)(IdempotencyRefusal::Unreplayable));
                    }
                };
                // The declared checks were made again by `Permissions`,
                // which runs first; the handler checks the first success
                // was allowed are asked again here, and the listing it
                // showed compared. A caller who lost access is refused
                // rather than served the stored success. A record kept
                // without an authorization (the operation was outside
                // `Permissions` then) has no checks and an unknown listing.
                #[cfg(feature = "permissions")]
                if !crate::permissions::reauthorize(
                    job.context(),
                    &authorization.unwrap_or(Value::Null),
                )
                .await?
                {
                    return Err((self.refusal)(IdempotencyRefusal::Unreplayable));
                }
                #[cfg(not(feature = "permissions"))]
                let _ = authorization;
                match job.replay_output(output) {
                    Ok(()) => Ok(()),
                    Err(_) => Err((self.refusal)(IdempotencyRefusal::Unreplayable)),
                }
            }
            Claim::Replay { .. } => Err((self.refusal)(IdempotencyRefusal::Mismatch)),
            Claim::InFlight {
                fingerprint: earlier,
            } if earlier != fingerprint => Err((self.refusal)(IdempotencyRefusal::Mismatch)),
            Claim::InFlight { .. } => Err((self.refusal)(IdempotencyRefusal::InFlight)),
            Claim::Fresh => unreachable!("a fresh claim is held above"),
        }
    }
}

/// Whether the token is one a client may send: at most [`MAX_TOKEN`]
/// visible ASCII characters, which a store can key and a log can show.
fn well_formed(token: &str) -> bool {
    token.len() <= MAX_TOKEN && token.bytes().all(|byte| byte.is_ascii_graphic())
}

impl Interceptor for Idempotency {
    fn before<'a>(&'a self, job: &'a mut DecodedJob<'_>) -> Hook<'a, Result<()>> {
        let metadata = job.metadata();
        let Some(member) = metadata.idempotency_token else {
            return Hook::Ready(Ok(()));
        };
        // One request has one idempotency state: a second `Idempotency`
        // covering the operation would take it over, and the first's claim
        // would never be settled.
        if job.context().attribute::<Attempt>().is_some() {
            return Hook::Ready(Err(crate::Error::internal(format!(
                "two Idempotency interceptors cover {}; scope them apart with `.only(&[..])` or `.except(&[..])`",
                job.operation().name
            ))));
        }
        if !metadata.idempotency_token_sent {
            // An older API version without the token: its clients cannot
            // send one, so its requests run as they always did.
            job.context().set_attribute(Attempt { claim: None });
            return Hook::Ready(Ok(()));
        }
        let mut input = job.input().to_json();
        let token = input
            .as_object_mut()
            .and_then(|members| members.remove(member.name));
        let token = match token {
            Some(Value::String(token)) if !token.is_empty() => token,
            _ if self.required => {
                return Hook::Ready(Err((self.refusal)(IdempotencyRefusal::Missing {
                    member: member.name,
                })));
            }
            _ => {
                job.context().set_attribute(Attempt { claim: None });
                return Hook::Ready(Ok(()));
            }
        };
        if !well_formed(&token) {
            return Hook::Ready(Err((self.refusal)(IdempotencyRefusal::Invalid {
                member: member.name,
            })));
        }
        let caller = match self.caller.bind(
            "Idempotency",
            job.context(),
            job.operation(),
            job.metadata(),
        ) {
            Ok(caller) => caller,
            Err(error) => return Hook::Ready(Err(error)),
        };
        let fingerprint = Fingerprint::of(&input);
        let key = IdempotencyKey::new(job.service().id, job.operation().id, caller, token);
        Hook::wait(self.claim(job, key, fingerprint))
    }

    fn after<'a>(&'a self, job: &'a mut OperationJob<'_>) -> Hook<'a, ()> {
        // A success with a permission obligation unsatisfied fails here,
        // before it could be stored for replay (`Permissions` is registered
        // first, so it unwinds after this).
        #[cfg(feature = "permissions")]
        crate::permissions::settle(job);
        let Some(claim) = job
            .context()
            .attribute::<Attempt>()
            .and_then(|attempt| attempt.claim)
        else {
            return Hook::Ready(());
        };
        // The current version's output, before any older version's
        // conversion: a replay converts it again for the retry's version.
        let output = match job.outcome() {
            Some(Outcome::Output(output)) => Some(output.to_json()),
            _ => None,
        };
        // What a replay of the success must be authorized for again: only
        // a stored success needs it.
        #[cfg(feature = "permissions")]
        let authorization = output
            .as_ref()
            .and_then(|_| crate::permissions::stored_checks(job.context()));
        #[cfg(not(feature = "permissions"))]
        let authorization = None;
        Hook::wait(claim.finish(output, authorization))
    }

    fn prepare(&mut self, prepare: &Prepare<'_>) -> std::result::Result<(), String> {
        // Records the registration order for `Permissions`, which refuses
        // to follow.
        prepare.builtin("idempotency", "permissions");
        if self.retention.is_zero() || self.lease.is_zero() || self.store_timeout.is_zero() {
            return Err(
                "an idempotency retention, lease and store timeout must be positive".to_owned(),
            );
        }
        if self.clock.is_none() {
            return Err(
                "Idempotency requires a wall-clock source on this target: call Idempotency::clock(...)"
                    .into(),
            );
        }
        if self.attempt_id.is_none() {
            return Err(
                "Idempotency requires a unique attempt-id generator on this target: call Idempotency::attempt_id_generator(...)"
                    .into(),
            );
        }
        #[cfg(target_arch = "wasm32")]
        if self.store_timeout_configured {
            return Err(
                "Idempotency::store_timeout is not enforced on wasm32 (no built-in timer); enforce store timeouts inside your IdempotencyStore implementation or omit store_timeout"
                    .into(),
            );
        }
        let tokened = |operation: &&'static OperationInfo| {
            prepare
                .metadata(operation)
                .is_some_and(|metadata| metadata.idempotency_token.is_some())
        };
        let mut problems = Vec::new();
        let streams: Vec<_> = prepare
            .operations()
            .filter(&tokened)
            .filter(|op| op.server_stream)
            .map(|op| op.name)
            .collect();
        if !streams.is_empty() {
            problems.push(format!("Idempotency cannot replay response streams: {}. Keep transactional business deduplication in the service", streams.join(", ")));
        }
        if let Err(problem) = self.caller.prepare("Idempotency", prepare, |metadata| {
            metadata.idempotency_token.is_some() && metadata.idempotency_token_sent
        }) {
            problems.push(problem);
        }
        let unreplayable: Vec<&str> = prepare
            .operations()
            .filter(&tokened)
            .filter(|operation| !operation.server_stream)
            .filter(|operation| {
                prepare
                    .metadata(operation)
                    .is_some_and(|metadata| !metadata.replays_output)
            })
            .map(|operation| operation.name)
            .collect();
        if !unreplayable.is_empty() {
            problems.push(format!(
                "Idempotency cannot replay the output of {}: the bindings predate replay (regenerate them)",
                unreplayable.join(", ")
            ));
        }
        if problems.is_empty() {
            return Ok(());
        }
        Err(format!(
            "{}. Leave such operations out with `.except(&[..])`",
            problems.join("; ")
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use axum::http::{HeaderValue, Request};

    use super::{DEADLINE_GRACE, DEFAULT_LEASE, Idempotency, MAX_TOKEN, well_formed};
    use crate::Context;
    use crate::idempotency::MemoryIdempotencyStore;

    fn request() -> Context {
        let (parts, ()) = Request::new(()).into_parts();
        Context::new(HeaderValue::from_static("r-1"), None, parts)
    }

    #[test]
    fn a_claim_lapses_by_its_lease_and_never_long_after_the_deadline() {
        let idempotency = Idempotency::new(MemoryIdempotencyStore::new(), |_| None);
        let context = request();
        assert_eq!(idempotency.lease_for(&context), DEFAULT_LEASE);
        context.set_deadline(Instant::now() + Duration::from_secs(30));
        let lease = idempotency.lease_for(&context);
        assert!(
            lease <= Duration::from_secs(30) + DEADLINE_GRACE,
            "{lease:?}"
        );
        assert!(lease > DEADLINE_GRACE, "{lease:?}");
        // A lease longer than the retention would outlive the record.
        let short = Idempotency::new(MemoryIdempotencyStore::new(), |_| None)
            .retention(Duration::from_secs(10));
        assert_eq!(short.lease_for(&request()), Duration::from_secs(10));
    }

    #[test]
    fn tokens_are_short_visible_ascii() {
        assert!(well_formed("3f2b8c1e-5d4a-4c6b-9e7f-0a1b2c3d4e5f"));
        assert!(well_formed(&"x".repeat(MAX_TOKEN)));
        assert!(!well_formed(&"x".repeat(MAX_TOKEN + 1)));
        for bad in ["with space", "tab\t", "line\n", "caf\u{e9}", "\u{7f}"] {
            assert!(!well_formed(bad), "{bad:?}");
        }
    }

    #[tokio::test]
    async fn commit_outside_an_idempotent_request_is_a_wiring_error() {
        assert!(crate::idempotency::commit().await.is_err());
    }

    #[test]
    fn abandon_outside_an_idempotent_request_is_a_wiring_error() {
        assert!(crate::idempotency::abandon().is_err());
    }

    #[test]
    fn attempt_id_generator_overrides_default_and_prepare_rejects_missing_generator() {
        let with_custom = Idempotency::new(MemoryIdempotencyStore::new(), |_| None)
            .attempt_id_generator(|| "attempt-42".to_owned());
        assert_eq!(with_custom.attempt_id.as_ref().unwrap()(), "attempt-42");

        static SERVICE: crate::operation::ServiceInfo = crate::__generated::service_info(
            "test#Test",
            "2026-01-01",
            None,
            &[],
            &[],
            |_| None,
            None,
            None,
            None,
        );
        let ops = crate::Operations::builder(&SERVICE).build().unwrap();
        let builtins = std::cell::RefCell::new(crate::prepare::Builtins::default());
        let prepare = crate::Prepare::new(&ops, &builtins);

        let mut missing = Idempotency::new(MemoryIdempotencyStore::new(), |_| None);
        missing.attempt_id = None;
        let err = crate::Interceptor::prepare(&mut missing, &prepare).unwrap_err();
        assert!(err.contains("attempt_id_generator"), "{err}");
    }
}
