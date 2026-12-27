//! The Rust server runtime for APIs modelled in Crucible (`.cru`).
//!
//! A service depends on a model package; `crucible-build` generates an
//! interface per operation from it, and the service implements them. This
//! crate is everything else: the orchestrator and phased pipeline, the request
//! context, protocols, validation, errors, the service log and metrics
//! plumbing. See `docs/framework.md`.
//!
//! ```ignore
//! crucible_server_runtime_rust::include_service!();
//! use weather::{GetCityInput, GetCityOperation, GetCityOutput};
//! use crucible_server_runtime_rust::Result;
//!
//! impl GetCityOperation for Weather {
//!     async fn get_city(&self, input: GetCityInput) -> Result<GetCityOutput> {
//!         let id = self.context().request_id().to_owned();
//!         ...
//!     }
//! }
//!
//! let service = Crucible::builder(weather::operations(Arc::new(Weather::new(store))))
//!     .middleware(ServiceLog::errors_only())
//!     .exception_translator(ExceptionTranslator::new())
//!     .protocol(JsonProtocol)
//!     .build()?;
//!
//! // Or `host::http_on(service, listener)`. `axum::serve` leaves Nagle's
//! // algorithm on, which holds small stream chunks back, so turn it off.
//! use axum::serve::ListenerExt;
//! let listener = listener.tap_io(|stream| _ = stream.set_nodelay(true));
//! axum::serve(listener, service.into_router()).await?;
//! ```

// Single-threaded wasm32 retains `Arc` in shared public signatures (e.g.
// `Arc<Context>`, `Arc<S>`) for API uniformity with native targets even when
// inner types hold `!Send`/`!Sync` handlers or bodies.
#![cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]

include!(concat!(env!("OUT_DIR"), "/check_abi.rs"));

mod async_interceptor;
mod async_middleware;
mod async_operation_middleware;
mod auth_refusal;
pub mod body;
#[cfg(any(feature = "page-tokens", feature = "idempotency"))]
mod caller_binding;
#[cfg(any(feature = "page-tokens", feature = "idempotency"))]
mod canonical_json;
pub mod channels;
pub mod context;
mod deadline_exceeded;
mod decoded_job;
mod deferred_stream;
pub mod endpoint;
pub mod error;
mod event_stream;
mod exception_translator;
pub use event_stream::EventStream;
mod maybe_send;
mod streaming_output;
pub use streaming_output::StreamingOutput;
mod stream_completion;
mod stream_end;
mod stream_options;
pub use stream_completion::StreamCompletion;
pub use stream_end::StreamEnd;
pub use stream_options::StreamOptions;
#[cfg(all(feature = "explorer", not(target_arch = "wasm32")))]
pub mod explorer;
mod fn_middleware;
mod generated_operations_builder;
mod hook;
#[cfg(not(target_arch = "wasm32"))]
pub mod host;
#[cfg(feature = "idempotency")]
pub mod idempotency;
pub mod interceptor;
pub mod interceptors;
pub mod job;
#[cfg(all(feature = "logging", not(target_arch = "wasm32")))]
pub mod logging;
pub mod mcp;
pub mod middleware;
pub use auth_refusal::AuthRefusal;
pub mod middlewares;
mod opaque_error;
mod operation_job;
mod operation_metadata;
pub mod operation_middleware;
pub mod operations;
mod outcome;
#[cfg(feature = "page-tokens")]
pub mod page_tokens;
pub mod permissions;
mod prepare;
pub mod protocol;
mod resolution;
pub mod roles;
mod scoped;
pub mod service;
pub mod versioning;

// What the server shares with clients lives in crucible-wire, re-exported
// at the paths generated code names.
pub use crucible_wire::blob::Blob;
pub use crucible_wire::field::Field;
pub use crucible_wire::{blob, number, operation, time, validate};

pub use async_interceptor::AsyncInterceptor;
pub use async_middleware::AsyncMiddleware;
pub use async_operation_middleware::AsyncOperationAwareMiddleware;
pub use body::{Body, Response};
pub use context::{Context, RequestMeta, WithContext};
pub use deadline_exceeded::{DEADLINE_RESERVE, DeadlineExceeded};
pub use decoded_job::DecodedJob;
pub use error::{Error, FrameworkError, MAX_SOURCE_DEPTH, ModelledError, Result};
pub use exception_translator::ExceptionTranslator;
pub use fn_middleware::{FnMiddleware, FnOperationMiddleware, after_fn, before_fn, raw_before_fn};
pub use hook::Hook;
pub use interceptor::Interceptor;
pub use interceptors::{TypedInterceptor, for_operation};
pub use job::Job;
pub use maybe_send::{MaybeSend, MaybeSendSync};
pub use middleware::Middleware;
pub use opaque_error::OpaqueError;
pub use operation::{Operation, OperationInfo, ServiceInfo};
pub use operation_job::OperationJob;
pub use operation_metadata::OperationMetadata;
pub use operation_middleware::OperationAwareMiddleware;
pub use operations::{MissingOperations, Operations};
pub use outcome::Outcome;
pub use prepare::{Prepare, ServedOperation};
pub use protocol::{InvokeProtocol, JsonProtocol, Protocol, ProtocolMatch};
pub use resolution::Resolution;
pub use scoped::{InterceptorExt, OperationMiddlewareExt, ProtocolExt, Scoped};
#[cfg(not(target_arch = "wasm32"))]
pub use service::Endpoint;
pub use service::{BuildError, Builder, Crucible, RequestIdSource};
pub use versioning::{ApiVersion, Unversioned};

/// `#[crucible_server_runtime_rust::async_trait]` for implementing [`AsyncMiddleware`] and
/// `TypedInterceptor` with `async fn`.
pub use async_trait::async_trait;

/// What generated code names through `crucible_server_runtime_rust::__generated`, so a service
/// needs no direct dependency on serde, chrono or regex.
#[doc(hidden)]
pub mod __generated {
    #[cfg(all(feature = "explorer", not(target_arch = "wasm32")))]
    pub use crate::explorer::description::description as explorer_description;
    pub use crate::generated_operations_builder::OperationsBuilder;
    pub use crate::permissions::not_found as permission_not_found;
    /// The role catalogue types generated server `roles` modules state,
    /// and the client role registry's (`crucible_wire::roles`).
    pub mod roles {
        pub use crate::__crucible_role_authorizer as authorizer;
        #[cfg(feature = "roles")]
        pub use crate::roles::{
            BothHatches, CustomHatch, NoHatches, ServiceHatch, role_authorizer,
        };
        pub use crate::roles::{
            Grant, PermissionSet, RoleBinding, RoleCatalogue, RoleInfo, ScopeInfo, ScopeKind,
            ScopeRef,
        };
        pub use crucible_wire::roles::{RoleDescription, RolePermission};
    }
    pub use crate::{
        Context, Crucible, MaybeSend, MaybeSendSync, MissingOperations, ModelledError, Operation,
        OperationInfo, Operations, Result, ServiceInfo, WithContext, mcp, operations, versioning,
    };
    pub use __crucible_check_abi as check_abi;
    pub use crucible_wire::__generated::{error_info, member_info, operation_info, service_info};
    pub use crucible_wire::blob::Blob;
    pub use crucible_wire::field::Field;
    pub use crucible_wire::number::{BigDecimal, BigInteger};
    pub use crucible_wire::{
        channel, codec, error, field, number, open, operation, permissions, time, validate,
    };

    pub use chrono;
    pub use regex;
    pub use serde;
    pub use serde_json;
}

/// `roles::authorizer(source)` in generated bindings: the framework's
/// `RoleAuthorizer` over the model's catalogue, bounded by the hooks the
/// model needs (`BindingSource`, plus `ServiceGrants` and `CustomRoles` as
/// named). Without the `roles` feature it generates nothing.
#[cfg(feature = "roles")]
#[doc(hidden)]
#[macro_export]
macro_rules! __crucible_role_authorizer {
    ($catalogue:path, $hatches:ident $(, $bound:ident)*) => {
        /// The framework's `RoleAuthorizer` over [`CATALOGUE`], deciding
        /// from the bindings `source` reads. Its bounds are the hooks this
        /// model needs: `BindingSource`, plus `ServiceGrants` when a role
        /// grants `by service` and `CustomRoles` with custom roles, so a
        /// forgotten hook is a type error here.
        pub fn authorizer<B>(
            source: B,
        ) -> $crate::roles::RoleAuthorizer<B, $crate::roles::$hatches>
        where
            B: $crate::roles::BindingSource $(+ $crate::roles::$bound)*,
        {
            $crate::roles::role_authorizer(&$catalogue, source)
        }
    };
}

/// Without the `roles` feature, generated bindings have no
/// `roles::authorizer`.
#[cfg(not(feature = "roles"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __crucible_role_authorizer {
    ($($tokens:tt)*) => {};
}

/// Includes the Rust server bindings generated for this crate's model.
/// Call at crate root; a `Weather` service declares `pub mod weather`
/// exposing its models, exceptions and operation traits directly.
#[macro_export]
macro_rules! include_service {
    () => {
        include!(concat!(env!("OUT_DIR"), "/crucible_service.rs"));
    };
}

/// Exact numbers for `bigInteger` and `bigDecimal` members.
pub use crucible_wire::number::{BigDecimal, BigInteger};
