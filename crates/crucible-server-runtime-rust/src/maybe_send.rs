//! Target-conditional thread-safety bounds (`Send` / `Send + Sync` on native
//! targets; unrestricted on single-threaded `wasm32`).

use std::future::Future;
use std::pin::Pin;

/// `Send` on native targets; implemented for all types on `wasm32`.
#[cfg(not(target_arch = "wasm32"))]
pub trait MaybeSend: Send {}
#[cfg(not(target_arch = "wasm32"))]
impl<T: Send + ?Sized> MaybeSend for T {}

/// `Send` on native targets; implemented for all types on `wasm32`.
#[cfg(target_arch = "wasm32")]
pub trait MaybeSend {}
#[cfg(target_arch = "wasm32")]
impl<T: ?Sized> MaybeSend for T {}

/// `Send + Sync` on native targets; implemented for all types on `wasm32`.
#[cfg(not(target_arch = "wasm32"))]
pub trait MaybeSendSync: Send + Sync {}
#[cfg(not(target_arch = "wasm32"))]
impl<T: Send + Sync + ?Sized> MaybeSendSync for T {}

/// `Send + Sync` on native targets; implemented for all types on `wasm32`.
#[cfg(target_arch = "wasm32")]
pub trait MaybeSendSync {}
#[cfg(target_arch = "wasm32")]
impl<T: ?Sized> MaybeSendSync for T {}

#[cfg(not(target_arch = "wasm32"))]
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
#[cfg(target_arch = "wasm32")]
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

#[cfg(not(target_arch = "wasm32"))]
pub type BoxError = Box<dyn std::error::Error + Send + Sync>;
#[cfg(target_arch = "wasm32")]
pub type BoxError = Box<dyn std::error::Error>;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::sync::Arc;

    fn assert_send_sync<T: Send + Sync + 'static>() {}

    #[test]
    fn native_runtime_types_remain_send_and_sync() {
        assert_send_sync::<crate::Crucible>();
        assert_send_sync::<crate::Context>();
        assert_send_sync::<crate::Operations>();
        assert_send_sync::<crate::Error>();
        assert_send_sync::<Box<dyn crate::Middleware>>();
        assert_send_sync::<Box<dyn crate::OperationAwareMiddleware>>();
        assert_send_sync::<Box<dyn crate::Interceptor>>();
        assert_send_sync::<Box<dyn crate::Protocol>>();
        assert_send_sync::<Box<dyn crate::endpoint::EndpointGuard>>();
        assert_send_sync::<Arc<dyn crate::channels::Pusher>>();
        #[cfg(feature = "permissions")]
        {
            assert_send_sync::<crate::permissions::Permissions>();
            assert_send_sync::<Arc<dyn crate::permissions::Authorizer>>();
        }
        #[cfg(feature = "page-tokens")]
        assert_send_sync::<crate::page_tokens::PageTokens>();
        #[cfg(feature = "idempotency")]
        assert_send_sync::<crate::idempotency::Idempotency>();
    }
}
