use crate::{Hook, Job, MaybeSendSync, Middleware, Prepare, Response, Result};

#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
pub trait AsyncMiddleware: MaybeSendSync + 'static {
    async fn before(&self, request: &mut Job) -> Result<()> {
        let _ = request;
        Ok(())
    }
    async fn after(&self, request: &mut Job, response: &mut Response) {
        let _ = (request, response);
    }
    fn complete(&self, request: &Job, response: &Response) {
        let _ = (request, response);
    }
    fn stream_complete(
        &self,
        request: &Job,
        response: &Response,
        completion: &crate::StreamCompletion,
    ) {
        let _ = (request, response, completion);
    }
    fn prepare(&mut self, prepare: &Prepare<'_>) -> std::result::Result<(), String> {
        let _ = prepare;
        Ok(())
    }
}
impl<T: AsyncMiddleware> Middleware for T {
    fn before<'a>(&'a self, request: &'a mut Job) -> Hook<'a, Result<()>> {
        Hook::Wait(AsyncMiddleware::before(self, request))
    }
    fn after<'a>(&'a self, request: &'a mut Job, response: &'a mut Response) -> Hook<'a, ()> {
        Hook::Wait(AsyncMiddleware::after(self, request, response))
    }
    fn complete(&self, request: &Job, response: &Response) {
        AsyncMiddleware::complete(self, request, response);
    }
    fn stream_complete(
        &self,
        request: &Job,
        response: &Response,
        completion: &crate::StreamCompletion,
    ) {
        AsyncMiddleware::stream_complete(self, request, response, completion);
    }
    fn prepare(&mut self, prepare: &Prepare<'_>) -> std::result::Result<(), String> {
        AsyncMiddleware::prepare(self, prepare)
    }
}
