use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use http::{HeaderName, HeaderValue};
#[cfg(not(target_arch = "wasm32"))]
use {
    super::Endpoint,
    crate::body::Body,
    bytes::Bytes,
    http::Request,
    http_body::Body as HttpBody,
    std::convert::Infallible,
    tower::util::BoxCloneSyncService,
    tower::{Layer, Service, ServiceExt},
};

use super::{Crucible, DEFAULT_BODY_LIMIT, Inner, Reject, RequestIdGenerator, RequestIdSource};
use crate::error::ModelledError;
use crate::middlewares::ServiceLog;
use crate::operation::{Operation, OperationInfo};
use crate::operations::Operations;
use crate::permissions::Requirements;
use crate::protocol::{InvokeProtocol, JsonProtocol, Protocol};
use crate::validate::Rejection;
use crate::versioning::Unversioned;
use crate::{
    ExceptionTranslator, Interceptor, MaybeSendSync, Middleware, OperationAwareMiddleware, Prepare,
};

#[cfg(not(target_arch = "wasm32"))]
type Wrap = Box<dyn FnOnce(Endpoint) -> Endpoint + Send + Sync>;

impl Crucible {
    pub fn builder(operations: Operations) -> Builder {
        Builder {
            operations,
            middleware: Vec::new(),
            operation_middleware: Vec::new(),
            interceptors: Vec::new(),
            protocols: Vec::new(),
            translator: ExceptionTranslator::new(),
            #[cfg(not(target_arch = "wasm32"))]
            layers: Vec::new(),
            reject: None,
            body_limit: DEFAULT_BODY_LIMIT,
            body_limits: Vec::new(),
            request_timeout: None,
            stream_options: crate::StreamOptions::default(),
            request_id: None,
            request_id_generator: None,
            #[cfg(target_arch = "wasm32")]
            clock: None,
            unversioned: None,
            pusher: None,
        }
    }
}

pub struct Builder {
    stream_options: crate::StreamOptions,
    operations: Operations,
    middleware: Vec<Box<dyn Middleware>>,
    operation_middleware: Vec<Box<dyn OperationAwareMiddleware>>,
    interceptors: Vec<Box<dyn Interceptor>>,
    protocols: Vec<Box<dyn Protocol>>,
    translator: ExceptionTranslator,
    #[cfg(not(target_arch = "wasm32"))]
    layers: Vec<Wrap>,
    reject: Option<Reject>,
    body_limit: usize,
    body_limits: Vec<BodyLimit>,
    request_timeout: Option<Duration>,
    request_id: Option<RequestIdSource>,
    request_id_generator: Option<RequestIdGenerator>,
    #[cfg(target_arch = "wasm32")]
    clock: Option<crate::context::WasmClock>,
    unversioned: Option<Unversioned>,
    pusher: Option<Arc<dyn crate::channels::Pusher>>,
}

#[cfg(not(target_arch = "wasm32"))]
type BodyLimit = Box<dyn Fn(&OperationInfo) -> Option<usize> + Send + Sync>;
#[cfg(target_arch = "wasm32")]
type BodyLimit = Box<dyn Fn(&OperationInfo) -> Option<usize>>;

impl Builder {
    pub fn stream_options(mut self, options: crate::StreamOptions) -> Self {
        self.stream_options = options;
        self
    }
    /// Transport before hooks run before protocol identification, after hooks after encoding.
    pub fn middleware(mut self, middleware: impl Middleware) -> Self {
        self.middleware.push(Box::new(middleware));
        self
    }
    pub fn middlewares(
        mut self,
        middleware: impl IntoIterator<Item = Box<dyn Middleware>>,
    ) -> Self {
        self.middleware.extend(middleware);
        self
    }
    /// Policies with guaranteed operation metadata, before input decoding.
    pub fn operation_middleware(mut self, middleware: impl OperationAwareMiddleware) -> Self {
        self.operation_middleware.push(Box::new(middleware));
        self
    }
    pub fn operation_middlewares(
        mut self,
        middleware: impl IntoIterator<Item = Box<dyn OperationAwareMiddleware>>,
    ) -> Self {
        self.operation_middleware.extend(middleware);
        self
    }
    /// Decoded invocation extensions. Registration order within this stage is execution order.
    pub fn interceptor(mut self, interceptor: impl Interceptor) -> Self {
        self.interceptors.push(Box::new(interceptor));
        self
    }
    pub fn interceptors(
        mut self,
        interceptors: impl IntoIterator<Item = Box<dyn Interceptor>>,
    ) -> Self {
        self.interceptors.extend(interceptors);
        self
    }
    /// Protocols are alternatives: only the first claiming protocol decodes/writes.
    pub fn protocol(mut self, protocol: impl Protocol) -> Self {
        self.protocols.push(Box::new(protocol));
        self
    }
    /// Serve the tools carried by generated service metadata on the configured path.
    /// Service generation must enable `.mcp()` in its build script.
    #[cfg(any(feature = "mcp", not(target_arch = "wasm32")))]
    pub fn mcp(mut self, config: crate::mcp::McpConfig) -> Self {
        let protocol = crate::mcp::McpProtocol::new(config, self.operations.service.mcp_tools);
        self.protocols.insert(0, Box::new(protocol));
        self
    }
    /// Serve the embedded local-development API explorer. Generate its static
    /// description with `crucible_build::model(..).server().explorer()`.
    #[cfg(all(feature = "explorer", not(target_arch = "wasm32")))]
    pub fn explorer(mut self, explorer: crate::explorer::Explorer) -> Self {
        self.protocols.insert(0, Box::new(explorer));
        self
    }
    pub fn protocols(mut self, protocols: impl IntoIterator<Item = Box<dyn Protocol>>) -> Self {
        self.protocols.extend(protocols);
        self
    }
    /// Orchestrator error rules cover failures in every entered phase.
    pub fn exception_translator(mut self, translator: ExceptionTranslator) -> Self {
        self.translator = translator;
        self
    }
    pub fn defaults(self) -> Self {
        use crate::ProtocolExt;
        // Older API versions' operations too: one a later version removed
        // is still served at the versions that had it.
        let mut names: Vec<&'static str> = self
            .operations
            .entries
            .values()
            .chain(
                self.operations
                    .versions
                    .older
                    .iter()
                    .flat_map(|older| older.operations.entries.values()),
            )
            .map(|entry| entry.info.name)
            .collect();
        names.dedup();
        self.middleware(ServiceLog::errors_only())
            .protocol(JsonProtocol.only(&names))
            .protocol(InvokeProtocol)
    }

    /// Wraps the whole service in a tower layer, outside the phased pipeline:
    /// for work on the response as sent, such as compression or counting
    /// the bytes that leave. Like extensions, the first added is outermost.
    /// Every host runs the layers: HTTP, Lambda HTTP events and direct
    /// invokes alike, so swapping hosts keeps them. A layer's errors must be
    /// answered inside it (tower's `HandleErrorLayer`); the response body may
    /// be any HTTP body.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn tower_layer<L, S, B>(mut self, layer: L) -> Self
    where
        L: Layer<Endpoint, Service = S> + Send + Sync + 'static,
        S: Service<Request<Body>, Response = http::Response<B>, Error = Infallible>
            + Clone
            + Send
            + Sync
            + 'static,
        S::Future: Send + 'static,
        B: HttpBody<Data = Bytes> + Send + 'static,
        B::Error: Into<axum::BoxError>,
    {
        self.layers.push(Box::new(move |inner: Endpoint| {
            BoxCloneSyncService::new(
                layer
                    .layer(inner)
                    .map_response(|response: http::Response<B>| response.map(Body::new)),
            )
        }));
        self
    }

    /// How a rejected request becomes the service's validation error. Needed
    /// when the generator could not fill that error itself.
    pub fn on_rejection(
        mut self,
        reject: impl Fn(&Rejection) -> Box<dyn ModelledError> + MaybeSendSync + 'static,
    ) -> Self {
        self.reject = Some(Arc::new(reject));
        self
    }

    /// Where a request's id comes from, before the host's id (the Lambda
    /// invocation's) and a fresh one. Ids empty or over 128 bytes are
    /// replaced. Trust an inbound header only behind an edge that sets it.
    pub fn request_id(mut self, source: RequestIdSource) -> Self {
        self.request_id = Some(source);
        self
    }

    /// Generates a fresh request id when neither [`Builder::request_id`] nor
    /// [`RequestMeta::request_id`](crate::RequestMeta::request_id) supplies one.
    /// Useful on `wasm32` hosts (for example delegating to Web Crypto
    /// `crypto.randomUUID()`) and in
    /// deterministic tests. Invalid or overlong ids fall back to the default
    /// generator.
    pub fn request_id_generator(
        mut self,
        generator: impl Fn() -> String + MaybeSendSync + 'static,
    ) -> Self {
        self.request_id_generator = Some(Arc::new(generator));
        self
    }

    /// Wall-clock source (duration since the Unix epoch) used for request
    /// timestamps and latency measurements on `wasm32` targets.
    #[cfg(target_arch = "wasm32")]
    pub fn clock(mut self, clock: impl Fn() -> Duration + MaybeSendSync + 'static) -> Self {
        self.clock = Some(Arc::new(clock));
        self
    }

    /// How a request that names no API version is served, for a `.cru`
    /// model: at the oldest supported version, refused (`Unversioned::Required`),
    /// or at the version a resolver chooses. Without this override the model's
    /// `unversioned` policy applies. A model that requires a release only
    /// permits `Required`; another override fails at [`Builder::build`].
    pub fn api_version(mut self, unversioned: Unversioned) -> Self {
        self.unversioned = Some(unversioned);
        self
    }

    /// The largest request body any operation reads. Admission extensions run
    /// before buffering; the selected protocol rejects larger buffered bodies
    /// as a validation error. Streaming bodies enforce the limit while read.
    pub fn body_limit(mut self, bytes: usize) -> Self {
        self.body_limit = bytes;
        self
    }

    /// A body limit for one operation, overriding [`Builder::body_limit`].
    pub fn operation_body_limit<O: Operation>(self, bytes: usize) -> Self {
        let id = O::INFO.id;
        self.body_limits(move |op| (op.id == id).then_some(bytes))
    }

    /// Body limits chosen per operation, for example from a trait in the
    /// model: `limits(op)` is asked once per operation at `build`, and
    /// `None` keeps the service-wide limit. Later calls win.
    pub fn body_limits(
        mut self,
        limits: impl Fn(&OperationInfo) -> Option<usize> + MaybeSendSync + 'static,
    ) -> Self {
        self.body_limits.push(Box::new(limits));
        self
    }

    /// How long a request may take, from its arrival until its outcome is
    /// settled. On native targets, past it the framework stops the request and
    /// fails it with [`DeadlineExceeded`](crate::DeadlineExceeded). Set it
    /// below what waits in front of the service: a CDN's origin timeout
    /// (CloudFront's is 30 s by default), or a gateway's. Otherwise the caller
    /// has gone before the service answers. A host's own deadline, such as a
    /// Lambda invocation's, applies with or without it; the earlier wins.
    ///
    /// On `wasm32`, the runtime has no built-in timer, so [`Builder::build`]
    /// refuses a configured `request_timeout` rather than silently ignoring it;
    /// enforce request deadlines in the host and optionally pass an advisory
    /// deadline in the `deadline_at` field of [`RequestMeta`](crate::RequestMeta).
    pub fn request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = Some(timeout);
        self
    }

    /// What delivers pushes to connections on the Lambda host, where the
    /// process holds no sockets: usually
    /// `ManagementApiPusher(your_management_api)`.
    pub fn channel_pusher(mut self, pusher: Arc<dyn crate::channels::Pusher>) -> Self {
        self.pusher = Some(pusher);
        self
    }

    pub fn build(mut self) -> Result<Crucible, BuildError> {
        let service = self.operations.service;
        let version_header = HeaderName::from_bytes(service.version_header.as_bytes())
            .map_err(|_| BuildError::InvalidVersionHeader)?;
        let version_vary = HeaderValue::from_str(version_header.as_str())
            .map_err(|_| BuildError::InvalidVersionHeader)?;
        if service.unversioned_required
            && self
                .unversioned
                .as_ref()
                .is_some_and(|policy| !matches!(policy, Unversioned::Required))
        {
            return Err(BuildError::UnversionedRequired);
        }
        let unversioned = self.unversioned.unwrap_or({
            if service.unversioned_required {
                Unversioned::Required
            } else {
                Unversioned::Oldest
            }
        });
        let invalid_duration = |duration: Duration| {
            #[cfg(not(target_arch = "wasm32"))]
            {
                duration.is_zero() || std::time::Instant::now().checked_add(duration).is_none()
            }
            #[cfg(target_arch = "wasm32")]
            {
                duration.is_zero()
            }
        };
        #[cfg(target_arch = "wasm32")]
        if self.request_timeout.is_some() {
            return Err(BuildError::Prepare(
                "Builder::request_timeout is not enforced on wasm32 (no built-in timer); enforce request deadlines in the host or omit request_timeout".into(),
            ));
        }
        if self.stream_options.max_event_bytes < 256
            || self
                .stream_options
                .heartbeat_interval
                .is_some_and(invalid_duration)
            || self
                .stream_options
                .idle_timeout
                .is_some_and(invalid_duration)
        {
            return Err(BuildError::Prepare("stream max_event_bytes must be at least 256 and configured heartbeat/idle durations must be positive".into()));
        }
        let builtins = std::cell::RefCell::new(crate::prepare::Builtins::default());
        let prepare = Prepare::new(&self.operations, &builtins);
        for middleware in &mut self.middleware {
            middleware.prepare(&prepare).map_err(BuildError::Prepare)?;
        }
        for middleware in &mut self.operation_middleware {
            middleware.prepare(&prepare).map_err(BuildError::Prepare)?;
        }
        for interceptor in &mut self.interceptors {
            interceptor.prepare(&prepare).map_err(BuildError::Prepare)?;
        }
        for protocol in &mut self.protocols {
            protocol.prepare(&prepare).map_err(BuildError::Prepare)?;
        }
        // Only `Permissions` builds a designated not-found error: without it
        // a hidden or missing resource would have no answer of that shape.
        if let Some(shape) = self.operations.service.not_found
            && !builtins.borrow().order.contains(&"permissions")
        {
            return Err(BuildError::Prepare(format!(
                "the model answers a missing resource with `{shape}` (`notFound` in the service), which only Permissions builds: install Permissions with a not_found_factory"
            )));
        }
        // Only `Permissions` enforces declared requirements: a served
        // operation that declares them outside it would run unchecked. Each
        // API version's entry is checked on its own, since a scope decides
        // on the description a request at that version carries.
        let unenforced: Vec<String> = {
            let builtins = builtins.borrow();
            prepare
                .served()
                .filter(|served| {
                    matches!(served.metadata.requirements, Requirements::List(_))
                        && !builtins.authorized.contains(&served.key())
                })
                .map(|served| served.label())
                .collect()
        };
        if !unenforced.is_empty() {
            return Err(BuildError::Prepare(format!(
                "no Permissions covers {}, so their declared requirements would go unchecked: install Permissions (the `permissions` feature) for them, or Permissions::shadow() to record without refusing",
                unenforced.join(", ")
            )));
        }
        if self.protocols.is_empty() {
            return Err(BuildError::NoProtocol);
        }
        let reject = match (self.reject, self.operations.service.reject) {
            (Some(reject), _) => reject,
            (None, Some(generated)) => Arc::new(generated) as Reject,
            (None, None) => return Err(BuildError::NoRejection),
        };
        let body_limit = |info| {
            self.body_limits
                .iter()
                .rev()
                .find_map(|limits| limits(info))
        };
        for entry in self.operations.entries.values_mut() {
            entry.body_limit = body_limit(entry.info);
        }
        for older in &mut self.operations.versions.older {
            for entry in older.operations.entries.values_mut() {
                entry.body_limit = body_limit(entry.info);
            }
        }
        let fallback = self
            .protocols
            .iter()
            .position(|p| p.fallback())
            .unwrap_or(0);
        let signed = self
            .operations
            .entries
            .values()
            .any(|entry| entry.info.sender.is_some());
        let core = Crucible {
            inner: Arc::new(Inner {
                stream_options: self.stream_options,
                operations: self.operations,
                middleware: self.middleware,
                operation_middleware: self.operation_middleware,
                interceptors: self.interceptors,
                protocols: self.protocols,
                fallback,
                translator: self.translator,
                reject,
                body_limit: self.body_limit,
                #[cfg(not(target_arch = "wasm32"))]
                request_timeout: self.request_timeout,
                request_id: self.request_id,
                request_id_generator: self.request_id_generator,
                #[cfg(target_arch = "wasm32")]
                clock: self.clock,
                unversioned,
                version_header,
                version_vary,
                signed,
                #[cfg(not(target_arch = "wasm32"))]
                connections: Arc::new(crate::channels::Connections::new()),
                pusher: self.pusher,
            }),
            #[cfg(not(target_arch = "wasm32"))]
            endpoint: None,
        };
        #[cfg(target_arch = "wasm32")]
        {
            Ok(core)
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            if self.layers.is_empty() {
                return Ok(core);
            }
            let chain = core.clone();
            let mut endpoint: Endpoint =
                BoxCloneSyncService::new(tower::service_fn(move |request: Request<Body>| {
                    let chain = chain.clone();
                    async move { Ok::<_, Infallible>(chain.dispatch(request).await) }
                }));
            // The last added wraps the chain first, so the first added is outermost.
            for wrap in self.layers.into_iter().rev() {
                endpoint = wrap(endpoint);
            }
            Ok(Crucible {
                endpoint: Some(endpoint),
                ..core
            })
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum BuildError {
    /// The service description contains an invalid HTTP release header name.
    InvalidVersionHeader,
    /// A builder override would weaken the model's required release policy.
    UnversionedRequired,
    /// No protocol was registered, so nothing can identify requests.
    NoProtocol,
    /// The service's validation error needs members crucible cannot fill:
    /// give the builder `on_rejection`.
    NoRejection,
    /// An extension's `prepare` refused the service, saying why.
    Prepare(String),
}

impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidVersionHeader => {
                "the service release header is not a valid HTTP header name"
            }
            Self::UnversionedRequired => {
                "the model requires a release header: api_version must be Required"
            }
            Self::NoProtocol => "no protocol is registered",
            Self::NoRejection => {
                "the validation error has required members crucible cannot fill: call on_rejection"
            }
            Self::Prepare(reason) => reason,
        })
    }
}

impl std::error::Error for BuildError {}
