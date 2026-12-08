//! Synchronous checks and outcome transforms, plus raw transport checks.
use crate::{Hook, Job, MaybeSendSync, Middleware, OperationAwareMiddleware, OperationJob, Result};

#[cfg(not(target_arch = "wasm32"))]
type Before = Box<dyn Fn(&mut OperationJob<'_>) -> Result<()> + Send + Sync>;
#[cfg(target_arch = "wasm32")]
type Before = Box<dyn Fn(&mut OperationJob<'_>) -> Result<()>>;

#[cfg(not(target_arch = "wasm32"))]
type After = Box<dyn Fn(&mut OperationJob<'_>) + Send + Sync>;
#[cfg(target_arch = "wasm32")]
type After = Box<dyn Fn(&mut OperationJob<'_>)>;

pub struct FnOperationMiddleware {
    before: Option<Before>,
    after: Option<After>,
}
pub fn before_fn(
    before: impl Fn(&mut OperationJob<'_>) -> Result<()> + MaybeSendSync + 'static,
) -> FnOperationMiddleware {
    FnOperationMiddleware {
        before: Some(Box::new(before)),
        after: None,
    }
}
pub fn after_fn(
    after: impl Fn(&mut OperationJob<'_>) + MaybeSendSync + 'static,
) -> FnOperationMiddleware {
    FnOperationMiddleware {
        before: None,
        after: Some(Box::new(after)),
    }
}
impl FnOperationMiddleware {
    pub fn and_after(
        mut self,
        after: impl Fn(&mut OperationJob<'_>) + MaybeSendSync + 'static,
    ) -> Self {
        self.after = Some(Box::new(after));
        self
    }
}
impl OperationAwareMiddleware for FnOperationMiddleware {
    fn before<'a>(&'a self, job: &'a mut OperationJob<'_>) -> Hook<'a, Result<()>> {
        Hook::Ready(self.before.as_ref().map_or(Ok(()), |before| before(job)))
    }
    fn after<'a>(&'a self, job: &'a mut OperationJob<'_>) -> Hook<'a, ()> {
        if let Some(after) = &self.after {
            after(job);
        }
        Hook::Ready(())
    }
}

#[cfg(not(target_arch = "wasm32"))]
type RawBefore = Box<dyn Fn(&mut Job) -> Result<()> + Send + Sync>;
#[cfg(target_arch = "wasm32")]
type RawBefore = Box<dyn Fn(&mut Job) -> Result<()>>;

pub struct FnMiddleware {
    before: RawBefore,
}
pub fn raw_before_fn(
    before: impl Fn(&mut Job) -> Result<()> + MaybeSendSync + 'static,
) -> FnMiddleware {
    FnMiddleware {
        before: Box::new(before),
    }
}
impl Middleware for FnMiddleware {
    fn before<'a>(&'a self, job: &'a mut Job) -> Hook<'a, Result<()>> {
        Hook::Ready((self.before)(job))
    }
}
