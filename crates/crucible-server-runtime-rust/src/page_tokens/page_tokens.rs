use std::sync::Arc;
use std::time::{Duration, SystemTime};

use serde_json::Value;
use sha2::{Digest, Sha256};

use super::PageKeys;
use super::scope::PageScope;
use super::token::{MAX_CURSOR, Sealer, cursor_capacity, default_clock, default_nonce};
use crate::caller_binding::CallerBinding;
use crate::canonical_json::write_canonical;
use crate::validate::Rejection;
use crate::{Context, DecodedJob, Error, Hook, Interceptor, MaybeSendSync, Prepare, Result};

/// The default token lifetime: long enough that no interactive session
/// notices, short enough that a leaked token is soon worthless.
const DEFAULT_TTL: Duration = Duration::from_secs(24 * 60 * 60);

/// The longest token lifetime. A token cannot be revoked short of dropping
/// its key, so one that outlives every listing it could resume is only a
/// liability; a longer lifetime is almost always a unit slip.
const MAX_TTL: Duration = Duration::from_secs(30 * 24 * 60 * 60);

#[cfg(not(target_arch = "wasm32"))]
type Refusal = Arc<dyn Fn(Rejection) -> Error + Send + Sync>;
#[cfg(target_arch = "wasm32")]
type Refusal = Arc<dyn Fn(Rejection) -> Error>;

/// Seals the pagination tokens of every `@paginated` operation it serves, and
/// opens the one a request carries before the operation runs (see the
/// [module docs](super)).
///
/// An `Interceptor`: it reads the decoded input, so the binding is the same
/// whichever protocol or binding carried a filter. Operations that are not
/// `@paginated` pass through untouched. Register it after `Permissions`
/// (the other order fails the build), so a refused request is refused
/// before its token is opened.
pub struct PageTokens {
    sealer: Arc<Sealer>,
    caller: CallerBinding,
    refusal: Refusal,
}

impl PageTokens {
    /// `caller` names who is asking, from the request context, so one
    /// caller's token does not open for another. The name must carry
    /// everything that scopes what the caller may see and is not in the
    /// operation's input (the principal's issuer, subject and tenant),
    /// encoded unambiguously (a JSON array, as
    /// `crucible_auth::Principal::caller_binding` writes).
    ///
    /// `None` names no one. A request it is returned for is refused as the
    /// service's internal error, unless [`allow_anonymous`](Self::allow_anonymous)
    /// lets it share the anonymous binding; on an operation that requires
    /// authentication it is refused regardless, since its caller was
    /// authenticated and the closure missed them.
    pub fn new(
        keys: PageKeys,
        caller: impl Fn(&Context) -> Option<String> + MaybeSendSync + 'static,
    ) -> Self {
        Self {
            sealer: Arc::new(Sealer {
                keys,
                ttl: DEFAULT_TTL,
                clock: default_clock(),
                nonce: default_nonce(),
                max_cursor: MAX_CURSOR,
            }),
            caller: CallerBinding::new(caller),
            refusal: Arc::new(Error::new),
        }
    }

    /// Lets every request the caller binding names no one for share one
    /// anonymous binding, on operations that admit anonymous callers
    /// (`@optionalAuth`, or no authentication): any anonymous caller's
    /// token opens for any other with the same filters. Without it `build`
    /// refuses an operation in scope that admits anonymous callers, since
    /// its anonymous requests would be refused.
    pub fn allow_anonymous(mut self) -> Self {
        self.caller.allow_anonymous();
        self
    }

    /// How long a token opens after it is issued: 24 hours by default, from
    /// one second to 30 days (`build` refuses any other), counted in whole
    /// seconds. The expiry is sealed into each token, so a change applies
    /// only to tokens issued after it: lowering it revokes nothing already
    /// issued (dropping the key that sealed them does).
    pub fn ttl(mut self, ttl: Duration) -> Self {
        Arc::make_mut(&mut self.sealer).ttl = ttl;
        self
    }

    /// The longest cursor `issue` accepts, in bytes: 4096 by default, from 1
    /// to 4096 (`build` refuses any other). Lower it so the longest token fits
    /// the model: `build` refuses a paginated operation whose token member's
    /// `@length` max is smaller than [`max_token_length`](Self::max_token_length).
    /// [`cursor_capacity`](Self::cursor_capacity) gives the largest cursor a
    /// model limit allows.
    pub fn max_cursor(mut self, bytes: usize) -> Self {
        Arc::make_mut(&mut self.sealer).max_cursor = bytes;
        self
    }

    /// The length in characters of the longest token this issues, which is
    /// `4 + len(key id) + ceil(4 * (48 + max_cursor) / 3)`: the format and
    /// separators, the current key's id, and the base64url (unpadded) of a
    /// 24-byte nonce, an 8-byte expiry, the cursor and a 16-byte tag. At the
    /// default cursor of 4096 bytes and a 2-character key id that is 5532.
    pub fn max_token_length(&self) -> usize {
        self.sealer.longest_token()
    }

    /// The largest `max_cursor` whose longest token is at most `token_length`
    /// characters under the current key, capped at 4096; `None` when not even
    /// a one-byte cursor fits. For a model with `@length(max: 2048)` on the
    /// token member: `tokens.max_cursor(tokens.cursor_capacity(2048)?)`.
    pub fn cursor_capacity(&self, token_length: usize) -> Option<usize> {
        cursor_capacity(self.sealer.keys.current().id.len(), token_length)
    }

    /// The clock expiry is read from, for deterministic tests and `wasm32`
    /// hosts (where `SystemTime::now()` is unavailable).
    pub fn clock(mut self, clock: impl Fn() -> SystemTime + MaybeSendSync + 'static) -> Self {
        Arc::make_mut(&mut self.sealer).clock = Some(Arc::new(clock));
        self
    }

    /// Generates the 24-byte random nonce for each sealed XChaCha20-Poly1305
    /// token. Required on `wasm32` (for example backed by Web Crypto
    /// `crypto.getRandomValues`); native targets default to the OS CSPRNG.
    pub fn nonce_generator(
        mut self,
        generator: impl Fn() -> [u8; 24] + MaybeSendSync + 'static,
    ) -> Self {
        Arc::make_mut(&mut self.sealer).nonce = Some(Arc::new(generator));
        self
    }

    /// How a token that does not open is answered. By default it is the
    /// rejection itself, which the service answers as its validation error
    /// naming the token member; a service with its own reason for it (an
    /// `invalidPaginationToken` enum value, say) builds that error here.
    pub fn refusal(
        mut self,
        refusal: impl Fn(Rejection) -> Error + MaybeSendSync + 'static,
    ) -> Self {
        self.refusal = Arc::new(refusal);
        self
    }

    fn scope(&self, job: &DecodedJob<'_>) -> Result<Option<PageScope>> {
        let Some(pagination) = job.metadata().pagination else {
            return Ok(None);
        };
        // An input is a structure, so its JSON form is an object; anything
        // else (a value that did not serialize) would make a token the
        // request carries look absent and bind the listing to nothing.
        let mut input = job.input().to_json();
        let Some(members) = input.as_object_mut() else {
            return Err(Error::internal(format!(
                "{}: the input is not an object, so its page token cannot be read",
                job.operation().name
            )));
        };
        if let Some(size) = pagination.page_size {
            members.remove(size.name);
        }
        let token = members.remove(pagination.input_token.name);
        let caller =
            self.caller
                .bind("PageTokens", job.context(), job.operation(), job.metadata())?;
        let binding = binding(
            job.service().id,
            job.operation().id,
            caller.as_deref(),
            &input,
        );
        let resumed = match token {
            None | Some(Value::Null) => None,
            Some(Value::String(token)) if token.is_empty() => None,
            Some(Value::String(token)) => Some(self.sealer.open(&binding, &token).map_err(|_| {
                (self.refusal)(Rejection::constraint(
                    pagination.input_token.name,
                    "the pagination token is not valid for this request; start the listing again",
                ))
            })?),
            // `build` refuses an operation whose token is a map, so this is
            // an input whose token member is not the model's.
            Some(_) => {
                return Err(Error::internal(format!(
                    "{}: the page token member `{}` is not a string",
                    job.operation().name,
                    pagination.input_token.name
                )));
            }
        };
        Ok(Some(PageScope::new(self.sealer.clone(), binding, resumed)))
    }
}

impl Interceptor for PageTokens {
    fn before<'a>(&'a self, job: &'a mut DecodedJob<'_>) -> Hook<'a, Result<()>> {
        Hook::Ready(self.scope(job).map(|scope| {
            if let Some(scope) = scope {
                job.context().set_attribute(scope);
            }
        }))
    }

    fn prepare(&mut self, prepare: &Prepare<'_>) -> std::result::Result<(), String> {
        // Records the registration order for `Permissions`, which refuses
        // to follow.
        prepare.builtin("page_tokens", "permissions");
        if self.sealer.clock.is_none() {
            return Err(
                "PageTokens requires a wall-clock source on this target: call PageTokens::clock(...)"
                    .into(),
            );
        }
        if self.sealer.nonce.is_none() {
            return Err(
                "PageTokens requires a CSPRNG nonce source on this target: call PageTokens::nonce_generator(...)"
                    .into(),
            );
        }
        let ttl = self.sealer.ttl;
        if ttl < Duration::from_secs(1) || ttl > MAX_TTL {
            return Err(format!(
                "a page token lifetime is from one second to 30 days, not {ttl:?}"
            ));
        }
        let max_cursor = self.sealer.max_cursor;
        if !(1..=MAX_CURSOR).contains(&max_cursor) {
            return Err(format!(
                "a page cursor is from 1 to {MAX_CURSOR} bytes, not {max_cursor}"
            ));
        }
        // A sealed token is a string, so an operation whose token is a map
        // (which the IR allows) cannot resume from one; reading its token
        // as absent would restart every listing on its first page. Asked per
        // served entry: an older API version served by a handler of its own
        // has that handler's token.
        let mut problems: Vec<String> = prepare
            .served_operations()
            .filter_map(|served| {
                let pagination = served
                    .metadata
                    .pagination
                    .filter(|pagination| pagination.input_token_map)?;
                Some(format!(
                    "{}: PageTokens seals string tokens, and the page token `{}` is a map; \
                     leave the operation out of its scope",
                    served.label(),
                    pagination.input_token.name
                ))
            })
            .collect();
        // The longest token must fit the member that carries it: a token the
        // model's `@length` refuses on the way back would fail only for a
        // long cursor, at runtime. Asked per served entry, like the map check.
        let longest = self.sealer.longest_token();
        problems.extend(prepare.served_operations().filter_map(|served| {
            let pagination = served.metadata.pagination?;
            let limit = pagination.input_token_max_length?;
            if u64::try_from(longest).is_ok_and(|longest| longest <= limit) {
                return None;
            }
            let remedy = usize::try_from(limit)
                .ok()
                .and_then(|limit| self.cursor_capacity(limit))
                .map_or_else(
                    || "no cursor fits that limit; raise the model's `@length`".to_owned(),
                    |fit| format!("lower `PageTokens::max_cursor` to {fit} or raise the model's `@length`"),
                );
            Some(format!(
                "{}: the longest page token PageTokens issues is {longest} characters \
                 (a cursor of {max_cursor} bytes), and the page token `{}` allows {limit}; {remedy}",
                served.label(),
                pagination.input_token.name
            ))
        }));
        if let Err(problem) = self.caller.prepare("PageTokens", prepare, |metadata| {
            metadata.pagination.is_some()
        }) {
            problems.push(problem);
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(problems.join("; "))
        }
    }
}

/// What a token is bound to: the service, the operation, the caller and the
/// rest of the input. Each part is length-prefixed, so no two different
/// requests digest alike by moving bytes from one part to the next. The input
/// is written in a canonical form, so its digest does not depend on the order
/// members arrived in or a map iterated in.
fn binding(service: &str, operation: &str, caller: Option<&str>, input: &Value) -> [u8; 32] {
    let mut canonical = Vec::new();
    write_canonical(input, &mut canonical);
    let input = canonical;
    let mut digest = Sha256::new();
    digest.update(b"crucible page token binding v1");
    for part in [
        service.as_bytes(),
        operation.as_bytes(),
        caller.map_or(&b""[..], str::as_bytes),
        &input,
    ] {
        digest.update((part.len() as u64).to_be_bytes());
        digest.update(part);
    }
    digest.update([u8::from(caller.is_some())]);
    digest.finalize().into()
}

#[cfg(test)]
mod tests;
