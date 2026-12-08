//! Compile-time verification that generated Crucible server traits,
//! `permissions`, `roles`, `page_tokens`, and `Crucible::handle` compile on
//! `wasm32-unknown-unknown` with `!Send` service state and `!Send` futures.

#![cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]

use std::cell::RefCell;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::task::{Context as TaskContext, Poll};
use std::time::{Duration, UNIX_EPOCH};

use crucible_server_runtime_rust::page_tokens::{self, PageKeys, PageTokens};
use crucible_server_runtime_rust::permissions::{
    AuthorizationRequest, Authorizer, Check, Permissions, Verdict,
};
use crucible_server_runtime_rust::roles::{BindingSource, RoleBinding, Root, Unavailable};
use crucible_server_runtime_rust::{Body, Crucible, JsonProtocol, Response, Result, WithContext};

crucible_server_runtime_rust::include_service!();

use edge::{
    GetNoteInput, GetNoteOperation, GetNoteOutput, HealthOperation, HealthOutput, ListNotesInput,
    ListNotesOperation, ListNotesOutput, NoteSummary,
};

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

/// Service struct holding genuinely `!Send + !Sync` state (`Rc<RefCell<_>>`).
pub struct EdgeService {
    calls: Rc<RefCell<u32>>,
}

impl EdgeService {
    pub fn new() -> Self {
        Self {
            calls: Rc::new(RefCell::new(0)),
        }
    }
}

impl Default for EdgeService {
    fn default() -> Self {
        Self::new()
    }
}

impl HealthOperation for EdgeService {
    async fn health(&self) -> Result<HealthOutput> {
        let local = Rc::new(());
        YieldOnce(false).await;
        let _ = local;
        Ok(HealthOutput {
            status: "ok".into(),
        })
    }
}

impl GetNoteOperation for EdgeService {
    async fn get_note(&self, input: GetNoteInput) -> Result<GetNoteOutput> {
        // Hold a `!Send` value across an `.await` point.
        let local = Rc::new(());
        *self.calls.borrow_mut() += 1;
        YieldOnce(false).await;
        let _ = local;
        Ok(GetNoteOutput {
            note_id: input.note_id,
            body: format!("calls={}", self.calls.borrow()),
            request_id: self.context().request_id().to_owned(),
        })
    }
}

impl ListNotesOperation for EdgeService {
    async fn list_notes(&self, _input: ListNotesInput) -> Result<ListNotesOutput> {
        let local = Rc::new(());
        let cursor = page_tokens::resume()?;
        YieldOnce(false).await;
        let _ = local;
        let next_cursor = match cursor {
            None => Some(page_tokens::issue(b"page-2")?),
            Some(_) => None,
        };
        Ok(ListNotesOutput {
            notes: vec![NoteSummary {
                note_id: "n1".into(),
                body: "hello".into(),
            }],
            next_cursor,
        })
    }
}

/// `!Send + !Sync` caller principal stored in `Context::attribute`.
#[derive(Clone)]
pub struct EdgePrincipal {
    pub subject: String,
    pub marker: Rc<()>,
}

/// `!Send + !Sync` role binding source holding `!Send` values across `.await`.
pub struct EdgeBindings {
    marker: Rc<()>,
}

impl BindingSource for EdgeBindings {
    type Principal = EdgePrincipal;

    async fn bindings(
        &self,
        _principal: &Self::Principal,
        _root: Root<'_>,
        _fresh: bool,
    ) -> std::result::Result<Arc<[RoleBinding]>, Unavailable> {
        let local = self.marker.clone();
        YieldOnce(false).await;
        let _ = local;
        Ok(Arc::from([RoleBinding::new(
            edge::roles::Role::NoteReader.as_str(),
            edge::roles::Scope::AllNotes.as_str(),
            Vec::<&str>::new(),
        )]))
    }
}

/// Direct `!Send` custom `Authorizer` verifying `#[async_trait(?Send)]` on wasm32.
pub struct CustomEdgeAuthorizer {
    marker: Rc<()>,
}

#[async_trait::async_trait(?Send)]
impl Authorizer for CustomEdgeAuthorizer {
    async fn decide(
        &self,
        _request: &AuthorizationRequest<'_>,
        checks: &[Check],
    ) -> Result<Vec<Verdict>> {
        let local = self.marker.clone();
        YieldOnce(false).await;
        let _ = local;
        Ok(vec![Verdict::Allowed; checks.len()])
    }
}

/// Builds a `Crucible` server wired with `RoleAuthorizer`, `Permissions`,
/// `PageTokens` (with injected clock and nonce generator), and `JsonProtocol`.
pub fn build_service_with_roles() -> Crucible {
    let keys = PageKeys::new("k1", b"0123456789abcdef0123456789abcdef").expect("valid key");
    let authorizer = edge::roles::authorizer(EdgeBindings {
        marker: Rc::new(()),
    });
    let page_tokens = PageTokens::new(keys, |ctx| {
        ctx.attribute::<EdgePrincipal>()
            .map(|principal| principal.subject)
    })
    .clock(|| UNIX_EPOCH + Duration::from_secs(1_700_000_000))
    .nonce_generator(|| [0x42; 24]);

    let builder = Crucible::builder(edge::operations(Arc::new(EdgeService::new())))
        .interceptor(Permissions::new(authorizer))
        .interceptor(page_tokens)
        .request_id_generator(|| "edge-req-1".to_owned())
        .protocol(JsonProtocol);

    #[cfg(target_arch = "wasm32")]
    let builder = builder.clock(|| Duration::from_secs(1_700_000_000));

    builder.build().expect("valid service")
}

/// Builds a `Crucible` server with a custom `!Send` `Authorizer`.
pub fn build_service_with_custom_authorizer() -> Crucible {
    Crucible::builder(edge::operations(Arc::new(EdgeService::new())))
        .interceptor(Permissions::new(CustomEdgeAuthorizer {
            marker: Rc::new(()),
        }))
        .protocol(JsonProtocol)
        .build()
        .expect("valid service")
}

/// Entry point exercising `Crucible::handle` on `wasm32-unknown-unknown`.
pub async fn handle(request: http::Request<Body>) -> Response {
    let service = build_service_with_roles();
    let _other = build_service_with_custom_authorizer();
    service.handle(request).await
}
