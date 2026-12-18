use super::{Contract, Recorder, Violation};
use axum::body::{Body, to_bytes};
use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::Response;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

/// Checks every response of the service it wraps against a [`Contract`].
///
/// By default a response outside the model panics, failing the test that
/// sent the request; [`recording`](Self::recording) collects violations in a
/// [`Recorder`] instead. Wraps an Axum `Router` (`router.layer(..)`), a
/// `Crucible` service, or any Tower service answering `Request<Body>` with
/// `Response<Body>`. Each response body is buffered whole, which a test can
/// afford and a production server should not: install it in test builds only.
#[derive(Clone, Debug)]
pub struct ConformanceLayer {
    contract: Arc<Contract>,
    recorder: Option<Recorder>,
}

impl ConformanceLayer {
    pub fn new(contract: impl Into<Arc<Contract>>) -> Self {
        Self {
            contract: contract.into(),
            recorder: None,
        }
    }

    /// Records violations in `recorder` rather than panicking.
    pub fn recording(mut self, recorder: &Recorder) -> Self {
        self.recorder = Some(recorder.clone());
        self
    }
}

/// [`ConformanceLayer::new`], which panics on the first response outside the model.
pub fn enforce_layer(contract: impl Into<Arc<Contract>>) -> ConformanceLayer {
    ConformanceLayer::new(contract)
}

impl<S> tower::Layer<S> for ConformanceLayer {
    type Service = ConformanceService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        ConformanceService {
            inner,
            layer: self.clone(),
        }
    }
}

/// The service a [`ConformanceLayer`] wraps around another.
#[derive(Clone, Debug)]
pub struct ConformanceService<S> {
    inner: S,
    layer: ConformanceLayer,
}

impl<S> tower::Service<Request> for ConformanceService<S>
where
    S: tower::Service<Request, Response = Response> + Clone + Send + 'static,
    S::Future: Send + 'static,
{
    type Response = Response;
    type Error = S::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Response, S::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, request: Request) -> Self::Future {
        // The clone that was polled ready serves this call; the fresh clone
        // waits for the next poll_ready.
        let clone = self.inner.clone();
        let mut inner = std::mem::replace(&mut self.inner, clone);
        let layer = self.layer.clone();
        Box::pin(async move {
            let method = request.method().to_string();
            let target = target(&request);
            let response = inner.call(request).await?;
            Ok(check(
                &layer.contract,
                layer.recorder.as_ref(),
                method,
                target,
                response,
            )
            .await)
        })
    }
}

/// The same check as an Axum `from_fn_with_state` middleware:
/// `router.layer(axum::middleware::from_fn_with_state(contract, enforce))`
/// with an `Arc<Contract>`. Panics on a response outside the model.
pub async fn enforce(
    State(contract): State<Arc<Contract>>,
    request: Request,
    next: Next,
) -> Response {
    let method = request.method().to_string();
    let target = target(&request);
    let response = next.run(request).await;
    check(&contract, None, method, target, response).await
}

fn target(request: &Request) -> String {
    request
        .uri()
        .path_and_query()
        .map_or_else(|| request.uri().path().to_owned(), ToString::to_string)
}

async fn check(
    contract: &Contract,
    recorder: Option<&Recorder>,
    method: String,
    target: String,
    response: Response,
) -> Response {
    let (parts, body) = response.into_parts();
    let bytes = match to_bytes(body, usize::MAX).await {
        Ok(bytes) => bytes,
        Err(error) => panic!("{method} {target}: the response body could not be read: {error}"),
    };
    let findings = contract.check(&method, &target, parts.status, &parts.headers, &bytes);
    if !findings.is_empty() {
        let violation = Violation {
            method,
            target,
            status: parts.status,
            findings,
            body: String::from_utf8_lossy(&bytes).into_owned(),
        };
        match recorder {
            Some(recorder) => recorder.record(violation),
            None => panic!("{violation}"),
        }
    }
    Response::from_parts(parts, Body::from(bytes))
}
