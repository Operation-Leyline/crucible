//! The request context: what an implementation knows about the request
//! besides its input. Implementations read it as `self.context()`.

use std::fmt;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
#[cfg(not(target_arch = "wasm32"))]
use std::time::Instant;
use tracing::Instrument;
use tracing::instrument::WithSubscriber;

use http::request::Parts;
use http::{HeaderMap, HeaderValue};

use crate::MaybeSendSync;
use crate::OperationMetadata;
use crate::operation::OperationInfo;

#[cfg(not(target_arch = "wasm32"))]
tokio::task_local! {
    static CURRENT: Arc<Context>;
}

#[cfg(any(target_arch = "wasm32", test))]
mod thread_local_scope {
    use std::cell::RefCell;
    use std::pin::Pin;
    use std::sync::Arc;
    use std::task::{Context as TaskContext, Poll};

    use super::Context;

    thread_local! {
        static CURRENT: RefCell<Option<Arc<Context>>> = const { RefCell::new(None) };
    }

    pub(super) fn try_current() -> Option<Arc<Context>> {
        CURRENT.with(|slot| slot.borrow().as_ref().cloned())
    }

    struct Reset(Option<Arc<Context>>);

    impl Drop for Reset {
        fn drop(&mut self) {
            let previous = self.0.take();
            let _ = CURRENT.try_with(|slot| {
                *slot.borrow_mut() = previous;
            });
        }
    }

    pub(super) fn sync_scope<T>(context: Arc<Context>, call: impl FnOnce() -> T) -> T {
        let previous = CURRENT.with(|slot| slot.borrow_mut().replace(context));
        let _guard = Reset(previous);
        call()
    }

    pub(super) struct ScopedFuture<F> {
        context: Arc<Context>,
        future: Option<Pin<Box<F>>>,
    }

    impl<F> ScopedFuture<F> {
        pub(super) fn new(context: Arc<Context>, future: F) -> Self {
            Self {
                context,
                future: Some(Box::pin(future)),
            }
        }
    }

    impl<F: Future> Future for ScopedFuture<F> {
        type Output = F::Output;

        fn poll(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<Self::Output> {
            let this = &mut *self;
            let future = this
                .future
                .as_mut()
                .expect("Context::scope future polled after completion");
            sync_scope(this.context.clone(), || future.as_mut().poll(cx))
        }
    }

    impl<F> Drop for ScopedFuture<F> {
        fn drop(&mut self) {
            if let Some(future) = self.future.take() {
                sync_scope(self.context.clone(), || drop(future));
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub(crate) type WasmClock = Arc<dyn Fn() -> Duration>;

#[cfg(target_arch = "wasm32")]
#[derive(Default)]
struct AttributeMap(std::collections::HashMap<std::any::TypeId, Box<dyn std::any::Any>>);

#[cfg(target_arch = "wasm32")]
impl AttributeMap {
    fn new() -> Self {
        Self::default()
    }

    fn get<T: 'static>(&self) -> Option<&T> {
        self.0
            .get(&std::any::TypeId::of::<T>())
            .and_then(|value| value.downcast_ref::<T>())
    }

    fn insert<T: 'static>(&mut self, value: T) {
        self.0.insert(std::any::TypeId::of::<T>(), Box::new(value));
    }
}

#[cfg(target_arch = "wasm32")]
impl fmt::Debug for AttributeMap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AttributeMap").finish_non_exhaustive()
    }
}

/// What a host knows about a request before the service sees it, put in
/// the request's extensions: the id the platform gave it, and when the
/// platform stops waiting. The Lambda host sets both from the invocation.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Clone, Default)]
pub struct RequestMeta {
    pub request_id: Option<HeaderValue>,
    pub deadline: Option<Instant>,
}

/// What a `wasm32` host knows about a request before the service sees it,
/// put in the request's extensions: the id the platform gave it, and optional
/// wall-clock timestamps (durations since the Unix epoch, e.g. from JS
/// `Date.now()`). `deadline_at` is advisory on `wasm32` (the runtime has no
/// built-in timer; the host enforces request cancellation).
#[cfg(target_arch = "wasm32")]
#[derive(Debug, Clone, Default)]
pub struct RequestMeta {
    pub request_id: Option<HeaderValue>,
    pub received_at: Option<Duration>,
    pub deadline_at: Option<Duration>,
}

pub struct Context {
    /// Visible ASCII by construction, so `request_id` reads it as text.
    request_id: HeaderValue,
    operation: OnceLock<&'static OperationInfo>,
    operation_metadata: OnceLock<OperationMetadata>,
    api_version: OnceLock<crate::versioning::ApiVersion>,
    #[cfg(not(target_arch = "wasm32"))]
    received: Instant,
    #[cfg(not(target_arch = "wasm32"))]
    deadline: Mutex<Option<Instant>>,
    #[cfg(target_arch = "wasm32")]
    received_at: Option<Duration>,
    #[cfg(target_arch = "wasm32")]
    deadline_at: Mutex<Option<Duration>>,
    #[cfg(target_arch = "wasm32")]
    clock: Option<WasmClock>,
    /// The request head, held once: the job reads it from here.
    pub(crate) request: Parts,
    #[cfg(not(target_arch = "wasm32"))]
    attributes: Mutex<http::Extensions>,
    #[cfg(target_arch = "wasm32")]
    attributes: Mutex<AttributeMap>,
    span: tracing::Span,
    dispatch: tracing::Dispatch,
}

impl fmt::Debug for Context {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut s = f.debug_struct("Context");
        s.field("request_id", &self.request_id)
            .field("operation", &self.operation)
            .field("operation_metadata", &self.operation_metadata)
            .field("api_version", &self.api_version);
        #[cfg(not(target_arch = "wasm32"))]
        s.field("received", &self.received)
            .field("deadline", &self.deadline);
        #[cfg(target_arch = "wasm32")]
        s.field("received_at", &self.received_at)
            .field("deadline_at", &self.deadline_at);
        s.field("request", &self.request)
            .field("attributes", &self.attributes)
            .field("span", &self.span)
            .finish_non_exhaustive()
    }
}

impl Context {
    pub(crate) fn new(
        request_id: HeaderValue,
        operation: Option<&'static OperationInfo>,
        request: Parts,
    ) -> Self {
        let span = tracing::info_span!(
            "crucible.request",
            request_id = request_id.to_str().unwrap_or_default(),
            operation = operation.map_or("unknown", |op| op.name)
        );
        Self {
            request_id,
            operation: operation.map_or_else(OnceLock::new, OnceLock::from),
            operation_metadata: OnceLock::new(),
            api_version: OnceLock::new(),
            #[cfg(not(target_arch = "wasm32"))]
            received: Instant::now(),
            #[cfg(not(target_arch = "wasm32"))]
            deadline: Mutex::new(None),
            #[cfg(target_arch = "wasm32")]
            received_at: None,
            #[cfg(target_arch = "wasm32")]
            deadline_at: Mutex::new(None),
            #[cfg(target_arch = "wasm32")]
            clock: None,
            request,
            #[cfg(not(target_arch = "wasm32"))]
            attributes: Mutex::new(http::Extensions::new()),
            #[cfg(target_arch = "wasm32")]
            attributes: Mutex::new(AttributeMap::new()),
            span,
            dispatch: tracing::dispatcher::get_default(Clone::clone),
        }
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn new_with_timing(
        request_id: HeaderValue,
        operation: Option<&'static OperationInfo>,
        request: Parts,
        received_at: Option<Duration>,
        clock: Option<WasmClock>,
    ) -> Self {
        let mut context = Self::new(request_id, operation, request);
        context.received_at = received_at.or_else(|| clock.as_ref().map(|clock| clock()));
        context.clock = clock;
        context
    }

    /// The context of the request this task is serving.
    ///
    /// # Panics
    /// Outside a request: on a task the framework did not start, or on a task
    /// spawned without [`Context::scope`].
    pub fn current() -> Arc<Context> {
        Self::try_current()
            .expect("no request context: not on a request's task (see Context::scope)")
    }

    pub fn try_current() -> Option<Arc<Context>> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            CURRENT.try_with(Arc::clone).ok()
        }
        #[cfg(target_arch = "wasm32")]
        {
            thread_local_scope::try_current()
        }
    }

    /// Runs `future` with this context current: for a task an implementation
    /// spawns, which does not inherit it.
    pub async fn scope<F: Future>(self: Arc<Self>, future: F) -> F::Output {
        let span = self.span.clone();
        let dispatch = self.dispatch.clone();
        #[cfg(not(target_arch = "wasm32"))]
        {
            CURRENT
                .scope(self, future)
                .instrument(span)
                .with_subscriber(dispatch)
                .await
        }
        #[cfg(target_arch = "wasm32")]
        {
            thread_local_scope::ScopedFuture::new(self, future)
                .instrument(span)
                .with_subscriber(dispatch)
                .await
        }
    }

    /// Restores request context and tracing while a response body is polled
    /// or synchronously disposed on a host task.
    pub(crate) fn scope_sync<T>(self: Arc<Self>, call: impl FnOnce() -> T) -> T {
        let span = self.span.clone();
        let dispatch = self.dispatch.clone();
        tracing::dispatcher::with_default(&dispatch, || {
            let _entered = span.enter();
            #[cfg(not(target_arch = "wasm32"))]
            {
                CURRENT.sync_scope(self, call)
            }
            #[cfg(target_arch = "wasm32")]
            {
                thread_local_scope::sync_scope(self, call)
            }
        })
    }

    /// The id this request goes by in logs and in the `x-request-id` header.
    pub fn request_id(&self) -> &str {
        self.request_id.to_str().unwrap_or_default()
    }

    pub(crate) fn request_id_header(&self) -> &HeaderValue {
        &self.request_id
    }

    /// The operation serving the request; `None` when no operation does.
    pub fn operation(&self) -> Option<&'static OperationInfo> {
        self.operation.get().copied()
    }

    /// Effective protocol and authentication settings after operation identification.
    /// Authentication schemes are metadata, not proof that credentials were verified.
    pub fn operation_metadata(&self) -> Option<&OperationMetadata> {
        self.operation_metadata.get()
    }

    pub(crate) fn select_metadata(&self, metadata: OperationMetadata) {
        self.operation_metadata
            .set(metadata)
            .expect("metadata selected once");
    }

    pub(crate) fn select_api_version(&self, version: crate::versioning::ApiVersion) {
        let _ = self.api_version.set(version);
    }

    /// The API version the request is served at, for a `.cru` model, with
    /// or without migrations; `None` for a service that names no release. A behaviour
    /// change branches on it
    /// (`self.context().api_version() < Some(V2026_11_01)`).
    pub fn api_version(&self) -> Option<crate::versioning::ApiVersion> {
        self.api_version.get().copied()
    }

    pub(crate) fn select_operation(&self, operation: &'static OperationInfo) {
        self.operation
            .set(operation)
            .expect("operation selected once");
        self.span.record("operation", operation.name);
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn received(&self) -> Instant {
        self.received
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn deadline(&self) -> Option<Instant> {
        *self.deadline.lock().expect("deadline lock")
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn set_deadline(&self, deadline: Instant) {
        *self.deadline.lock().expect("deadline lock") = Some(deadline);
    }

    /// When the host received this request (duration since the Unix epoch), if
    /// supplied through [`RequestMeta::received_at`] or [`Builder::clock`](crate::Builder::clock).
    #[cfg(target_arch = "wasm32")]
    pub fn received_at(&self) -> Option<Duration> {
        self.received_at
    }

    /// The request's advisory deadline (duration since the Unix epoch), if
    /// supplied by the host via [`RequestMeta::deadline_at`]. On `wasm32` the
    /// runtime has no built-in timer and does not cancel execution at this
    /// deadline.
    #[cfg(target_arch = "wasm32")]
    pub fn deadline_at(&self) -> Option<Duration> {
        *self.deadline_at.lock().expect("deadline lock")
    }

    /// Sets the request's advisory deadline (duration since the Unix epoch).
    #[cfg(target_arch = "wasm32")]
    pub fn set_deadline_at(&self, deadline: Duration) {
        *self.deadline_at.lock().expect("deadline lock") = Some(deadline);
    }

    /// Time elapsed since this request arrived. On `wasm32`, requires a wall
    /// clock injected on the builder; returns [`Duration::ZERO`] otherwise.
    pub(crate) fn elapsed(&self) -> Duration {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.received.elapsed()
        }
        #[cfg(target_arch = "wasm32")]
        {
            match (self.received_at, &self.clock) {
                (Some(start), Some(clock)) => clock().saturating_sub(start),
                _ => Duration::ZERO,
            }
        }
    }

    pub fn headers(&self) -> &HeaderMap {
        &self.request.headers
    }

    /// A value an extension stored for this request, such as the caller.
    pub fn attribute<T: Clone + MaybeSendSync + 'static>(&self) -> Option<T> {
        self.attributes
            .lock()
            .expect("attributes lock")
            .get::<T>()
            .cloned()
    }

    pub fn set_attribute<T: Clone + MaybeSendSync + 'static>(&self, value: T) {
        self.attributes
            .lock()
            .expect("attributes lock")
            .insert(value);
    }
}

/// `self.context()` for every type: the request context, read like a field
/// of the type implementing an operation.
pub trait WithContext {
    fn context(&self) -> Arc<Context> {
        Context::current()
    }
}

impl<T: ?Sized> WithContext for T {}

#[cfg(test)]
mod thread_local_scope_tests {
    use std::pin::Pin;
    use std::rc::Rc;
    use std::sync::Arc;
    use std::task::{Context as TaskContext, Poll};

    use http::{HeaderValue, Request};

    use super::{Context, thread_local_scope};

    fn make_context(id: &'static str) -> Arc<Context> {
        let (parts, ()) = Request::get("/").body(()).unwrap().into_parts();
        Arc::new(Context::new(HeaderValue::from_static(id), None, parts))
    }

    struct YieldOnce(bool);

    impl Future for YieldOnce {
        type Output = ();
        fn poll(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<()> {
            if self.0 {
                Poll::Ready(())
            } else {
                self.0 = true;
                cx.waker().wake_by_ref();
                Poll::Pending
            }
        }
    }

    #[tokio::test]
    async fn interleaved_unsync_futures_do_not_leak_context() {
        let first = make_context("req-1");
        let second = make_context("req-2");

        let f1 = thread_local_scope::ScopedFuture::new(first.clone(), async {
            let local = Rc::new("one");
            assert_eq!(
                thread_local_scope::try_current().unwrap().request_id(),
                "req-1"
            );
            YieldOnce(false).await;
            assert_eq!(*local, "one");
            assert_eq!(
                thread_local_scope::try_current().unwrap().request_id(),
                "req-1"
            );
        });

        let f2 = thread_local_scope::ScopedFuture::new(second.clone(), async {
            let local = Rc::new("two");
            assert_eq!(
                thread_local_scope::try_current().unwrap().request_id(),
                "req-2"
            );
            YieldOnce(false).await;
            assert_eq!(*local, "two");
            assert_eq!(
                thread_local_scope::try_current().unwrap().request_id(),
                "req-2"
            );
        });

        futures_util::future::join(f1, f2).await;
        assert!(thread_local_scope::try_current().is_none());
    }

    #[test]
    fn nested_sync_scope_restores_on_panic() {
        let outer = make_context("outer");
        let inner = make_context("inner");
        thread_local_scope::sync_scope(outer, || {
            assert_eq!(
                thread_local_scope::try_current().unwrap().request_id(),
                "outer"
            );
            let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                thread_local_scope::sync_scope(inner, || {
                    assert_eq!(
                        thread_local_scope::try_current().unwrap().request_id(),
                        "inner"
                    );
                    panic!("boom");
                });
            }));
            assert!(panicked.is_err());
            assert_eq!(
                thread_local_scope::try_current().unwrap().request_id(),
                "outer"
            );
        });
        assert!(thread_local_scope::try_current().is_none());
    }

    #[test]
    fn dropping_pending_scoped_future_runs_destructors_in_scope_and_restores() {
        use std::cell::RefCell;

        struct RecordOnDrop(Rc<RefCell<Option<String>>>);
        impl Drop for RecordOnDrop {
            fn drop(&mut self) {
                *self.0.borrow_mut() =
                    thread_local_scope::try_current().map(|ctx| ctx.request_id().to_owned());
            }
        }

        let waker = std::task::Waker::noop();
        let mut cx = TaskContext::from_waker(waker);

        // Standalone cancellation: guard sees `req-d`, afterwards current is `None`.
        let seen = Rc::new(RefCell::new(None));
        let seen_in_drop = seen.clone();
        let mut fut = Box::pin(thread_local_scope::ScopedFuture::new(
            make_context("req-d"),
            async move {
                let _guard = RecordOnDrop(seen_in_drop);
                YieldOnce(false).await;
            },
        ));
        assert!(matches!(fut.as_mut().poll(&mut cx), Poll::Pending));
        assert!(thread_local_scope::try_current().is_none());
        drop(fut);
        assert_eq!(seen.borrow().as_deref(), Some("req-d"));
        assert!(thread_local_scope::try_current().is_none());

        // Nested cancellation: guard sees `inner`, afterwards `outer` is restored.
        let nested_seen = Rc::new(RefCell::new(None));
        let nested_seen_in_drop = nested_seen.clone();
        thread_local_scope::sync_scope(make_context("outer"), || {
            let mut inner = Box::pin(thread_local_scope::ScopedFuture::new(
                make_context("inner"),
                async move {
                    let _guard = RecordOnDrop(nested_seen_in_drop);
                    YieldOnce(false).await;
                },
            ));
            assert!(matches!(inner.as_mut().poll(&mut cx), Poll::Pending));
            assert_eq!(
                thread_local_scope::try_current().unwrap().request_id(),
                "outer"
            );
            drop(inner);
            assert_eq!(nested_seen.borrow().as_deref(), Some("inner"));
            assert_eq!(
                thread_local_scope::try_current().unwrap().request_id(),
                "outer"
            );
        });
        assert!(thread_local_scope::try_current().is_none());
    }
}
