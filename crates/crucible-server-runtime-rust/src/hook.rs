use crate::MaybeSend;
use crate::maybe_send::BoxFuture;

/// What a hook gives back: its result now, or a future to wait for. A hook
/// that needs no waiting returns `Ready` and costs no allocation; one that
/// does returns `Hook::wait(async move { .. })`.
pub enum Hook<'a, T> {
    Ready(T),
    Wait(BoxFuture<'a, T>),
}

impl<'a, T> Hook<'a, T> {
    pub fn wait(future: impl Future<Output = T> + MaybeSend + 'a) -> Self {
        Self::Wait(Box::pin(future))
    }

    /// The result, waiting for it if it is not ready.
    pub async fn resolve(self) -> T {
        match self {
            Self::Ready(value) => value,
            Self::Wait(future) => future.await,
        }
    }
}
