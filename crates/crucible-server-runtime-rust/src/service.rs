//! The orchestrator: routes a request, runs the phased pipeline around the
//! operation, and has the routing protocol write the response.

#[cfg(not(target_arch = "wasm32"))]
use std::convert::Infallible;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
#[cfg(not(target_arch = "wasm32"))]
use std::time::Duration;

use bytes::Bytes;
use futures_util::FutureExt;
use http::{HeaderName, HeaderValue, Request};
use http_body::Body as HttpBody;
#[cfg(not(target_arch = "wasm32"))]
use tower::util::BoxCloneSyncService;
#[cfg(not(target_arch = "wasm32"))]
use tower::{Service, ServiceExt};

use crate::body::{Body, Response};
use crate::context::{Context, RequestMeta};
use crate::error::{Error, FrameworkError, ModelledError};
use crate::operations::Operations;
use crate::protocol::{Answers, Invocation, InvokeProtocol, JsonProtocol, Protocol, ProtocolMatch};
use crate::validate::Rejection;
use crate::versioning::{self, Unversioned};
use crate::{
    DecodedJob, ExceptionTranslator, Interceptor, Job, Middleware, OperationAwareMiddleware,
    OperationJob, Outcome,
};

mod builder;
mod streaming_body;
#[cfg(test)]
mod version_policy_tests;

pub use builder::{BuildError, Builder};

/// The invocation answer when no protocol answered with JSON.
pub(crate) const INVOKE_FAILURE: &str =
    r#"{"error":{"__type":"InternalFailure","message":"no protocol answered the invocation"}}"#;

#[cfg(not(target_arch = "wasm32"))]
type Reject = Arc<dyn Fn(&Rejection) -> Box<dyn ModelledError> + Send + Sync>;
#[cfg(target_arch = "wasm32")]
type Reject = Arc<dyn Fn(&Rejection) -> Box<dyn ModelledError>>;

/// The service as a tower service: what a [`Builder::tower_layer`] wraps.
#[cfg(not(target_arch = "wasm32"))]
pub type Endpoint = BoxCloneSyncService<Request<Body>, Response, Infallible>;

/// Picks a request's id from the request: an inbound header a trusted edge
/// sets, say. `None` falls back to the host's id, then a fresh one.
pub type RequestIdSource = fn(&http::request::Parts) -> Option<HeaderValue>;

#[cfg(not(target_arch = "wasm32"))]
type RequestIdGenerator = Arc<dyn Fn() -> String + Send + Sync>;
#[cfg(target_arch = "wasm32")]
type RequestIdGenerator = Arc<dyn Fn() -> String>;

/// The longest request id taken from outside; a longer one is replaced.
const MAX_REQUEST_ID: usize = 128;
const REQUEST_ID: HeaderName = HeaderName::from_static("x-request-id");

fn panic_error(payload: Box<dyn std::any::Any + Send>) -> Error {
    let message = payload
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| payload.downcast_ref::<&str>().copied())
        .unwrap_or("non-string panic payload");
    Error::internal(format!("request panicked: {message}"))
}

fn recover<T>(call: impl FnOnce() -> T) -> crate::Result<T> {
    catch_unwind(AssertUnwindSafe(call)).map_err(panic_error)
}

pub(crate) async fn recover_async<T>(future: impl Future<Output = T>) -> crate::Result<T> {
    AssertUnwindSafe(future)
        .catch_unwind()
        .await
        .map_err(panic_error)
}

/// A fresh request id when neither the request nor the host supplied one.
#[cfg(not(target_arch = "wasm32"))]
fn request_id() -> HeaderValue {
    let mut text = [0u8; uuid::fmt::Hyphenated::LENGTH];
    let text = uuid::Uuid::new_v4().hyphenated().encode_lower(&mut text);
    HeaderValue::from_str(text).expect("a UUID is visible ASCII")
}

/// Monotonic fallback request id on `wasm32` when no header, host id, or
/// [`Builder::request_id_generator`] supplied one.
#[cfg(target_arch = "wasm32")]
fn request_id() -> HeaderValue {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = format!("req-{}", NEXT.fetch_add(1, Ordering::Relaxed));
    HeaderValue::from_str(&id).expect("monotonic id is visible ASCII")
}

/// Buffered bodies above this are refused during reading, unless the builder says otherwise.
pub const DEFAULT_BODY_LIMIT: usize = 10 * 1024 * 1024;

/// A service: its operations, its phased pipeline, and the protocols in it.
#[derive(Clone)]
pub struct Crucible {
    inner: Arc<Inner>,
    /// The layered service, when the builder added layers; every entry point
    /// goes through it. Without layers requests go straight to the chain.
    #[cfg(not(target_arch = "wasm32"))]
    endpoint: Option<Endpoint>,
}

struct Inner {
    stream_options: crate::StreamOptions,
    operations: Operations,
    middleware: Vec<Box<dyn Middleware>>,
    operation_middleware: Vec<Box<dyn OperationAwareMiddleware>>,
    interceptors: Vec<Box<dyn Interceptor>>,
    protocols: Vec<Box<dyn Protocol>>,
    fallback: usize,
    translator: ExceptionTranslator,
    reject: Reject,
    body_limit: usize,
    #[cfg(not(target_arch = "wasm32"))]
    request_timeout: Option<Duration>,
    request_id: Option<RequestIdSource>,
    request_id_generator: Option<RequestIdGenerator>,
    #[cfg(target_arch = "wasm32")]
    clock: Option<crate::context::WasmClock>,
    unversioned: Unversioned,
    version_header: HeaderName,
    version_vary: HeaderValue,
    /// Whether the current release has a sender-signed operation (decision
    /// 81), settled at build: only then can a request without a release be
    /// one, served at the current release.
    signed: bool,
    /// The sockets the HTTP host holds open.
    #[cfg(not(target_arch = "wasm32"))]
    connections: Arc<crate::channels::Connections>,
    /// What a Lambda service pushes through; unset, a push fails.
    pusher: Option<Arc<dyn crate::channels::Pusher>>,
}

impl Crucible {
    /// An axum router that hands every request to the service, through its
    /// layers. Layers added here instead apply on this host only; prefer
    /// [`Builder::tower_layer`], which every host runs.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn into_router(self) -> axum::Router {
        axum::Router::new().fallback_service(self)
    }

    /// Calls an operation by name with its input as JSON bytes, through the
    /// whole phased pipeline, without HTTP, and answers `{"output": ..}` or
    /// `{"error": ..}` as bytes. The input is read straight from `input`, in
    /// one pass. For direct Lambda invokes and in-process callers; needs an
    /// [`InvokeProtocol`] in the chain.
    pub async fn invoke_json(&self, operation: &str, input: impl Into<Bytes>) -> Bytes {
        self.invoke_json_with(operation, input, RequestMeta::default())
            .await
    }

    /// [`Crucible::invoke_json`] with what the host knows about the call.
    pub async fn invoke_json_with(
        &self,
        operation: &str,
        input: impl Into<Bytes>,
        meta: RequestMeta,
    ) -> Bytes {
        let mut request = Request::post("/")
            .body(Body::from(input.into()))
            .expect("a POST to / is a valid request");
        request.extensions_mut().insert(Invocation {
            operation: operation.to_owned(),
        });
        request.extensions_mut().insert(meta);
        let response = self.handle(request).await;
        crate::body::read_body_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap_or_else(|_| Bytes::from_static(INVOKE_FAILURE.as_bytes()))
    }

    /// [`Crucible::invoke_json`] with JSON values, for tests and callers
    /// that already hold one.
    pub async fn invoke(&self, operation: &str, input: serde_json::Value) -> serde_json::Value {
        let input = serde_json::to_vec(&input).unwrap_or_default();
        let answer = self.invoke_json(operation, input).await;
        serde_json::from_slice(&answer).unwrap_or_else(|_| {
            serde_json::from_str(INVOKE_FAILURE).expect("the failure envelope is JSON")
        })
    }

    /// The sockets this process holds open: the HTTP host's pusher.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn connections(&self) -> &Arc<crate::channels::Connections> {
        &self.inner.connections
    }

    /// What delivers a push to a connection id: the builder's
    /// [`Builder::channel_pusher`] if it has one, else on native targets this
    /// process's own sockets (the HTTP host's). On `wasm32`, where the runtime
    /// holds no sockets, pushes fail unless [`Builder::channel_pusher`] is set.
    pub fn pusher(&self) -> Arc<dyn crate::channels::Pusher> {
        match &self.inner.pusher {
            Some(pusher) => pusher.clone(),
            #[cfg(not(target_arch = "wasm32"))]
            None => self.inner.connections.clone(),
            #[cfg(target_arch = "wasm32")]
            None => Arc::new(crate::channels::UnavailablePusher),
        }
    }

    /// The pusher of an API Gateway event: the builder's, or one that says
    /// plainly this host holds no sockets.
    #[cfg(all(feature = "lambda", not(target_arch = "wasm32")))]
    pub(crate) fn lambda_pusher(&self) -> Arc<dyn crate::channels::Pusher> {
        match &self.inner.pusher {
            Some(pusher) => pusher.clone(),
            None => Arc::new(crate::channels::UnavailablePusher),
        }
    }

    /// The channel `name` picks, or the only channel when the service has one.
    #[cfg(all(feature = "lambda", not(target_arch = "wasm32")))]
    pub(crate) fn channel_named(&self, name: Option<&str>) -> Option<&crate::channels::Route> {
        let channels = &self.inner.operations.channels;
        match name {
            Some(name) => channels
                .iter()
                .find(|route| route.info().name == name || route.info().id == name),
            None if channels.len() == 1 => channels.first(),
            None => None,
        }
    }

    /// The channel whose path a WebSocket handshake requests.
    #[cfg(all(feature = "http", not(target_arch = "wasm32")))]
    fn channel_for(&self, request: &Request<Body>) -> Option<&crate::channels::Route> {
        if request.method() != http::Method::GET {
            return None;
        }
        self.inner
            .operations
            .channels
            .iter()
            .find(|route| route.info().path == request.uri().path())
    }

    /// Answers one request: a channel's handshake becomes a WebSocket once
    /// the pipeline accepts it; anything else goes through the layers and the
    /// phased pipeline.
    pub async fn handle(&self, request: Request<Body>) -> Response {
        #[cfg(all(feature = "http", not(target_arch = "wasm32")))]
        if let Some(route) = self.channel_for(&request) {
            return crate::channels::upgrade::serve(self, route, request).await;
        }
        self.handle_pipeline(request).await
    }

    /// [`Crucible::handle`] without the channel hosts: through the layers,
    /// then the phased pipeline.
    pub(crate) async fn handle_pipeline(&self, request: Request<Body>) -> Response {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(endpoint) = &self.endpoint {
            return match endpoint.clone().oneshot(request).await {
                Ok(response) => response,
                Err(never) => match never {},
            };
        }
        self.dispatch(request).await
    }

    async fn dispatch(&self, request: Request<Body>) -> Response {
        let inner = &self.inner;
        let (parts, body) = request.into_parts();
        let meta = parts.extensions.get::<RequestMeta>();
        let valid_id =
            |id: &HeaderValue| !id.is_empty() && id.len() <= MAX_REQUEST_ID && id.to_str().is_ok();
        let id = inner
            .request_id
            .and_then(|source| source(&parts))
            .or_else(|| meta.and_then(|meta| meta.request_id.clone()))
            .filter(valid_id)
            .or_else(|| {
                inner
                    .request_id_generator
                    .as_ref()
                    .and_then(|generate| HeaderValue::from_str(&generate()).ok())
                    .filter(valid_id)
            })
            .unwrap_or_else(request_id);
        #[cfg(not(target_arch = "wasm32"))]
        let (context, deadline) = {
            let host_deadline = meta.and_then(|meta| meta.deadline);
            let context = Arc::new(Context::new(id, None, parts));
            // The deadline the framework enforces: the host's, less the time the
            // after phases and the response need, or the service's own budget,
            // whichever comes first. The context holds it, so an extension or
            // an implementation budgets against the moment it is stopped.
            let deadline = host_deadline
                .map(|deadline| {
                    deadline
                        .checked_sub(crate::DEADLINE_RESERVE)
                        .unwrap_or(deadline)
                })
                .into_iter()
                // A budget too long for an `Instant` is no budget.
                .chain(
                    inner
                        .request_timeout
                        .and_then(|timeout| context.received().checked_add(timeout)),
                )
                .min();
            if let Some(deadline) = deadline {
                context.set_deadline(deadline);
            }
            (context, deadline)
        };
        #[cfg(target_arch = "wasm32")]
        let context = {
            let received_at = meta.and_then(|meta| meta.received_at);
            let host_deadline = meta.and_then(|meta| meta.deadline_at);
            let context = Arc::new(Context::new_with_timing(
                id,
                None,
                parts,
                received_at,
                inner.clock.clone(),
            ));
            // On `wasm32` the runtime has no built-in timer (`request_timeout`
            // is refused at `build()`); propagate any host-supplied advisory
            // deadline onto the context for handlers and extensions.
            if let Some(deadline) = host_deadline.map(|deadline| {
                deadline
                    .checked_sub(crate::DEADLINE_RESERVE)
                    .unwrap_or(deadline)
            }) {
                context.set_deadline_at(deadline);
            }
            context
        };
        let mut job = Job {
            service: inner.operations.service,
            context: context.clone(),
            body: Bytes::new(),
            raw_body: Some(body),
            body_limit: inner.body_limit,
            admission_limit: usize::MAX,
            body_read: crate::job::BodyRead::Pending,
            labels: Vec::new(),
            decode: None,
            decode_json: None,
            decode_bound: None,
            output_from_json: None,
            input: None,
            outcome: None,
            streaming_response: false,
            downgrade: None,
            downgrade_error: None,
            errors: None,
            error_revision: 0,
            response_headers: Default::default(),
            wants_snapshot: false,
            input_snapshot: None,
            designated_not_found: false,
        };
        context
            .scope(async move {
                let mut entered = Entered::default();
                // An early transport failure still uses its owner's error envelope.
                let mut selected = inner.fallback;
                // Keep the job and entered phases outside the unwind boundary so
                // a panic follows the same return path as an internal error.
                if let Err(error) = recover_async(async {
                    selected = inner
                        .protocols
                        .iter()
                        .position(|p| p.owns(job.request()))
                        .unwrap_or(inner.fallback);
                    let execute = self.execute(&mut job, &mut entered, &mut selected);
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        // Past the deadline the phase running is dropped, as a
                        // panic would end it: the phases entered still unwind.
                        let expired = match deadline {
                            None => {
                                execute.await;
                                false
                            }
                            Some(deadline) => {
                                tokio::select! {
                                    biased;
                                    () = execute => false,
                                    () = tokio::time::sleep_until(deadline.into()) => true,
                                }
                            }
                        };
                        if expired {
                            let elapsed = job.context().elapsed();
                            job.fail(Error::new(crate::DeadlineExceeded::new(elapsed)));
                        }
                    }
                    #[cfg(target_arch = "wasm32")]
                    {
                        execute.await;
                    }
                    // Decoded input is still present when an interceptor refuses or answers.
                    if entered.decoded && job.wants_snapshot && job.input_snapshot.is_none() {
                        job.input_snapshot = job.input.as_ref().map(|input| input.to_json());
                    }
                })
                .await
                {
                    job.fail(error);
                }
                let mut translated = None;
                self.translate(&mut job, &mut translated);
                for interceptor in inner.interceptors[..entered.interceptors].iter().rev() {
                    if let Err(error) = recover_async(async {
                        interceptor
                            .after(&mut OperationJob::new(&mut job))
                            .resolve()
                            .await;
                    })
                    .await
                    {
                        job.fail(error);
                    }
                    self.translate(&mut job, &mut translated);
                }
                for middleware in inner.operation_middleware[..entered.operation].iter().rev() {
                    if let Err(error) = recover_async(async {
                        middleware
                            .after(&mut OperationJob::new(&mut job))
                            .resolve()
                            .await;
                    })
                    .await
                    {
                        job.fail(error);
                    }
                    self.translate(&mut job, &mut translated);
                }
                self.translate(&mut job, &mut translated);
                let answers = Answers {
                    reject: &*inner.reject,
                    internal: inner.operations.service.internal,
                    unknown: inner.operations.service.unknown,
                };
                // An older version's client gets its version's output or
                // error. The conversion may call the service's hooks, so a
                // panic in one fails the request as any handler's would.
                if let Some(downgrade) = job.downgrade.clone()
                    && let Some(Outcome::Output(_)) = &job.outcome
                {
                    let Some(Outcome::Output(output)) = job.outcome.take() else {
                        unreachable!("checked above");
                    };
                    let mut converted = None;
                    let recovered = recover_async(async {
                        converted = Some(downgrade(output).await);
                    })
                    .await;
                    job.outcome = Some(match (recovered, converted) {
                        (Ok(()), Some(Ok(output))) => Outcome::Output(output),
                        (Ok(()), Some(Err(error))) | (Err(error), _) => Outcome::Failed(error),
                        (Ok(()), None) => Outcome::Failed(Error::internal(
                            "the output's conversion to its API version did not finish",
                        )),
                    });
                }
                // A hook's failure meets the exception rules, as a handler's
                // does; the after phases have already seen the current
                // version's outcome.
                self.translate(&mut job, &mut translated);
                crate::permissions::answer_not_found(&mut job);
                job.designated_not_found = matches!(
                    job.resolution(),
                    Some(crate::Resolution::Modelled(error))
                        if job.service.not_found == Some(error.shape_id())
                );
                job.downgrade_failure();
                let mut response = match job.outcome.take() {
                    Some(Outcome::Answered(response)) => response,
                    outcome => {
                        job.outcome = outcome;
                        self.write(&mut job, selected, &answers)
                    }
                };
                Self::response_headers(&mut job, &mut response);
                for middleware in inner.middleware[..entered.transport].iter().rev() {
                    if let Err(error) = recover_async(async {
                        middleware.after(&mut job, &mut response).resolve().await;
                    })
                    .await
                    {
                        job.fail(error);
                        response = self.write(&mut job, selected, &answers);
                        Self::response_headers(&mut job, &mut response);
                    }
                }
                // HEAD runs the normal pipeline, but never sends a response body,
                // including one supplied or transformed by transport middleware.
                if job.request().method == "HEAD"
                    && job.request().extensions.get::<Invocation>().is_none()
                {
                    // Preserve the representation's length before discarding its bytes.
                    if !response.headers().contains_key("content-length")
                        && !matches!(response.status().as_u16(), 100..=199 | 204 | 304)
                        && let Some(length) = response.body().size_hint().exact()
                    {
                        response
                            .headers_mut()
                            .insert("content-length", HeaderValue::from(length));
                    }
                    *response.body_mut() = Body::empty();
                }
                if entered.operation > 0 || entered.interceptors > 0 {
                    for interceptor in inner.interceptors[..entered.interceptors].iter().rev() {
                        if let Err(error) = recover(|| {
                            interceptor.complete(&OperationJob::new(&mut job), &response);
                        }) {
                            job.fail(error);
                            response = self.write(&mut job, selected, &answers);
                            Self::response_headers(&mut job, &mut response);
                        }
                    }
                    for middleware in inner.operation_middleware[..entered.operation].iter().rev() {
                        if let Err(error) = recover(|| {
                            middleware.complete(&OperationJob::new(&mut job), &response);
                        }) {
                            job.fail(error);
                            response = self.write(&mut job, selected, &answers);
                            Self::response_headers(&mut job, &mut response);
                        }
                    }
                }
                for middleware in inner.middleware[..entered.transport].iter().rev() {
                    if let Err(error) = recover(|| middleware.complete(&job, &response)) {
                        job.fail(error);
                        response = self.write(&mut job, selected, &answers);
                        Self::response_headers(&mut job, &mut response);
                    }
                }
                // A failing completion hook can replace the response with an error.
                if job.request().method == "HEAD"
                    && job.request().extensions.get::<Invocation>().is_none()
                {
                    *response.body_mut() = Body::empty();
                }
                if let Err(error) =
                    recover(|| inner.protocols[selected].decorate_response(&mut response))
                {
                    job.fail(error);
                    response = self.write(&mut job, selected, &answers);
                    Self::response_headers(&mut job, &mut response);
                    if job.request().method == "HEAD" {
                        *response.body_mut() = Body::empty();
                    }
                }
                if matches!(job.outcome, Some(Outcome::Stream(_))) {
                    return streaming_body::StreamingBody::attach(
                        response,
                        job,
                        self.inner.clone(),
                        entered,
                        selected,
                    );
                }
                if job.is_streaming_response() {
                    streaming_body::failed_opening(&mut job, &response, inner, &entered);
                }
                response
            })
            .await
    }

    fn response_headers(job: &mut Job, response: &mut Response) {
        response.headers_mut().extend(job.response_headers.drain());
        // Authentication is a typed refusal across protocols, including modeled factory substitutions.
        let refusal = match job.resolution() {
            Some(crate::Resolution::Framework(error)) => Some(error),
            _ => job.context().attribute::<FrameworkError>(),
        };
        if let Some(error @ (FrameworkError::Unauthenticated | FrameworkError::Forbidden)) = refusal
            && response.status().as_u16() == error.status()
            && job
                .context()
                .operation_metadata()
                .is_some_and(|metadata| metadata.bearer_auth)
        {
            response
                .headers_mut()
                .entry(http::header::WWW_AUTHENTICATE)
                .or_insert(HeaderValue::from_static(
                    if error == FrameworkError::Forbidden {
                        "Bearer error=\"insufficient_scope\""
                    } else {
                        "Bearer"
                    },
                ));
        }
        // The service's own not-found error is answered as the framework's
        // NotFound is: never cached, whether a hidden resource's (built by
        // the not-found factory) or a genuinely missing one's (the handler's),
        // so the two cannot be told apart, and visibility changes with
        // grants.
        let designated = job.designated_not_found
            || matches!(
                job.resolution(),
                Some(crate::Resolution::Modelled(error))
                    if job.service().not_found == Some(error.shape_id())
            );
        if designated {
            response.headers_mut().insert(
                http::header::CACHE_CONTROL,
                HeaderValue::from_static("no-store"),
            );
        }
        response
            .headers_mut()
            .entry(REQUEST_ID)
            .or_insert_with(|| job.context.request_id_header().clone());
    }

    fn write(&self, job: &mut Job, selected: usize, answers: &Answers<'_>) -> Response {
        let protocol = &self.inner.protocols[selected];
        if matches!(job.outcome, Some(Outcome::Stream(_))) {
            if protocol.supports_server_stream() {
                match recover(|| protocol.write_stream(job, answers)) {
                    Ok(response) => {
                        job.streaming_response = true;
                        return response;
                    }
                    Err(error) => job.fail(error),
                }
            } else {
                job.fail(Error::internal(
                    "selected protocol does not support response streaming",
                ));
            }
        }
        match recover(|| protocol.write(job, answers)) {
            Ok(response) => response,
            Err(error) => {
                job.fail(error);
                // Encoding an output may panic while encoding an internal error
                // still works. A broken error writer must not escape recovery.
                recover(|| protocol.write(job, answers)).unwrap_or_else(|_| {
                    let fallback = Answers {
                        internal: None,
                        unknown: None,
                        reject: answers.reject,
                    };
                    if job.request().extensions.get::<Invocation>().is_some() {
                        InvokeProtocol.write(job, &fallback)
                    } else {
                        JsonProtocol.write(job, &fallback)
                    }
                })
            }
        }
    }

    /// Settles the request's API version and returns the operations that
    /// serve it: the current table, or an older version's. A `.cru`
    /// service without migrations has one release and refuses any other; a
    /// service that names no release skips this.
    fn version<'a>(&'a self, job: &mut Job) -> crate::Result<&'a Operations> {
        let operations = &self.inner.operations;
        let versions = &operations.versions;
        let Some(current) = versions.current else {
            return Ok(operations);
        };
        // A WebSocket handshake names no release: it is the current one's.
        if crate::channels::is_handshake(&job.request().extensions) {
            job.context.select_api_version(current);
            return Ok(operations);
        }
        if self
            .inner
            .protocols
            .iter()
            .any(|protocol| protocol.current_version_only(job.request()))
        {
            job.context.select_api_version(current);
            job.response_headers
                .insert(self.inner.version_header.clone(), current.header());
            return Ok(operations);
        }
        // `None` is the current version.
        let pick = |name: &str| -> crate::Result<Option<&'a crate::operations::OlderVersion>> {
            if name == current.name() {
                return Ok(None);
            }
            versions
                .older
                .iter()
                .find(|older| older.version.name() == name)
                .map(Some)
                .ok_or_else(|| {
                    versioning::unsupported(
                        operations.service.version_header,
                        &versions.supported(),
                    )
                    .into()
                })
        };
        let header = job
            .request()
            .headers
            .get(&self.inner.version_header)
            .map(|value| value.to_str().unwrap_or_default().trim());
        let older = match header {
            Some(name) => pick(name)?,
            // A third party's request names no release of this API and is
            // written for the one that declares its operation, the current
            // (decision 81), whatever the builder chose for clients.
            None if self.inner.signed
                && self.inner.protocols.iter().any(|protocol| {
                    protocol
                        .route(job.request(), operations)
                        .and_then(|route| operations.entry(route.operation))
                        .is_some_and(|entry| entry.info.sender.is_some())
                }) =>
            {
                None
            }
            None => match &self.inner.unversioned {
                // No version, and none chosen: the oldest supported.
                Unversioned::Oldest => versions.older.first(),
                Unversioned::Required => {
                    return Err(versioning::missing(
                        operations.service.version_header,
                        &versions.supported(),
                    )
                    .into());
                }
                Unversioned::Resolve(resolver) => match resolver(job.request()) {
                    Some(name) => pick(&name)?,
                    None => versions.older.first(),
                },
            },
        };
        let (version, table) = match older {
            Some(older) => {
                if let Some(sunset) = &older.sunset {
                    job.response_headers.insert("sunset", sunset.clone());
                }
                (older.version, &older.operations)
            }
            None => (current, operations),
        };
        job.context.select_api_version(version);
        job.response_headers
            .insert(self.inner.version_header.clone(), version.header());
        // A cache keeps one response per version.
        job.response_headers
            .append(http::header::VARY, self.inner.version_vary.clone());
        Ok(table)
    }

    fn translate(&self, job: &mut Job, translated: &mut Option<u64>) {
        if matches!(job.outcome, Some(Outcome::Failed(_)))
            && *translated != Some(job.error_revision)
        {
            if let Err(error) = recover(|| self.inner.translator.apply(job)) {
                job.fail(error);
            }
            *translated = Some(job.error_revision);
        }
    }

    async fn execute(&self, job: &mut Job, entered: &mut Entered, selected: &mut usize) {
        if let Err(error) = self.forward(job, entered, selected).await {
            job.fail(error);
        }
    }

    async fn forward(
        &self,
        job: &mut Job,
        entered: &mut Entered,
        selected: &mut usize,
    ) -> crate::Result<()> {
        let inner = &self.inner;
        if let Some(protocol) = inner
            .protocols
            .get(*selected)
            .filter(|p| p.owns(job.request()))
        {
            protocol.admit(job).resolve().await?;
            if job.outcome.is_some() {
                return Ok(());
            }
        }
        for middleware in &inner.middleware {
            middleware.before(job).resolve().await?;
            entered.transport += 1;
            if job.outcome.is_some() {
                return Ok(());
            }
        }
        job.input = None;
        let operations = match self.version(job) {
            Ok(operations) => operations,
            Err(error) => {
                // Refused in the envelope of the protocol the request is for.
                *selected = inner
                    .protocols
                    .iter()
                    .position(|p| p.owns(job.request()))
                    .unwrap_or(inner.fallback);
                return Err(error);
            }
        };
        let mut route = None;
        for (index, protocol) in inner.protocols.iter().enumerate() {
            match protocol.identify(job, operations).resolve().await {
                // Keep the admitted owner's response decorator if a deadline
                // cancels identification before the protocol can claim the call.
                Ok(ProtocolMatch::Declined) if index == *selected => *selected = inner.fallback,
                Ok(ProtocolMatch::Declined) => {}
                Ok(ProtocolMatch::Claimed(found)) => {
                    *selected = index;
                    route = found;
                    break;
                }
                Err(error) => {
                    *selected = index;
                    return Err(error);
                }
            }
        }
        if job.outcome.is_some() {
            return Ok(());
        }
        let route = route.ok_or(FrameworkError::UnknownOperation)?;
        let entry = operations
            .entry(route.operation)
            .ok_or_else(|| Error::internal("protocol selected an unregistered operation"))?;
        job.downgrade = entry.downgrade.clone();
        job.downgrade_error = entry.downgrade_error.clone();
        job.errors = entry.errors;
        job.context.select_operation(entry.info);
        job.context.select_metadata(entry.metadata);
        job.labels = route.labels;
        job.decode = Some(entry.decode);
        job.decode_json = Some(entry.decode_json);
        job.decode_bound = Some(entry.decode_bound);
        job.output_from_json = entry.output_from_json;
        let limit = entry.body_limit.unwrap_or(inner.body_limit);
        let buffered = job.set_body_limit(limit);
        for middleware in &inner.operation_middleware {
            middleware
                .before(&mut OperationJob::new(job))
                .resolve()
                .await?;
            entered.operation += 1;
            if job.outcome.is_some() {
                return Ok(());
            }
        }
        buffered?;
        if let Some(rejection) = route.rejection {
            return Err(rejection.into());
        }
        // Earlier transport extensions cannot supply an unvalidated input.
        job.input = None;
        job.read_body().await?;
        inner.protocols[*selected].decode(job).resolve().await?;
        if job.input.is_none() {
            return Err(Error::internal("protocol did not decode an input"));
        }
        // An older version's input, read as the current one: interceptors
        // and the implementation see only current types.
        if let Some(upgrade) = &entry.upgrade {
            let input = job.input.take().expect("decoded input checked");
            // Logged as the client sent it, which the operation's
            // redactions describe; kept even before anything asks, since an
            // interceptor may ask after the input became the current one's.
            job.input_snapshot = Some(input.to_json());
            job.input = Some(upgrade(input).await?);
        }
        entered.decoded = true;
        for interceptor in &inner.interceptors {
            interceptor
                .before(&mut DecodedJob::new(job))
                .resolve()
                .await?;
            entered.interceptors += 1;
            if job.outcome.is_some() {
                return Ok(());
            }
        }
        if job.wants_snapshot && entry.upgrade.is_none() {
            job.input_snapshot = job.input.as_ref().map(|input| input.to_json());
        }
        #[cfg(not(target_arch = "wasm32"))]
        if entry.info.server_stream
            && job
                .request()
                .extensions
                .get::<crate::host::BufferedLambda>()
                .is_some()
        {
            return Err(Error::internal(
                "response streaming requires the Lambda streaming host",
            ));
        }
        if entry.info.server_stream && !inner.protocols[*selected].supports_server_stream() {
            return Err(Error::internal(
                "the selected protocol cannot serve response streams",
            ));
        }
        let input = job.input.take().expect("decoded input checked");
        job.outcome = Some(if let Some(invoke) = &entry.invoke_stream {
            match invoke(input).await {
                Ok(stream) => Outcome::Stream(stream),
                Err(error) => Outcome::Failed(error),
            }
        } else {
            match (entry.invoke)(input).await {
                Ok(output) => Outcome::Output(output),
                Err(error) => Outcome::Failed(error),
            }
        });
        if matches!(job.outcome, Some(Outcome::Failed(_))) {
            job.error_revision += 1;
        }
        Ok(())
    }
}

/// The service as a tower service, for mounting in an application's own
/// router or wrapping in layers on one host only: every call is
/// [`Crucible::handle`].
#[cfg(not(target_arch = "wasm32"))]
impl Service<Request<Body>> for Crucible {
    type Response = Response;
    type Error = Infallible;
    type Future = std::pin::Pin<Box<dyn Future<Output = Result<Response, Infallible>> + Send>>;

    fn poll_ready(
        &mut self,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Result<(), Infallible>> {
        std::task::Poll::Ready(Ok(()))
    }

    fn call(&mut self, request: Request<Body>) -> Self::Future {
        let service = self.clone();
        Box::pin(async move { Ok(service.handle(request).await) })
    }
}

#[derive(Default)]
struct Entered {
    transport: usize,
    operation: usize,
    interceptors: usize,
    decoded: bool,
}
