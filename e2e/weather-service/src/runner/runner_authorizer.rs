use crucible_auth::Principal;
use crucible_server_runtime_rust::Result;
use crucible_server_runtime_rust::permissions::{AuthorizationRequest, Authorizer, Check, Verdict};

/// Holds `runner:connect` for every runner (`runner-*`); a stranger is
/// denied at the handshake.
pub struct RunnerAuthorizer;

#[crucible_server_runtime_rust::async_trait]
impl Authorizer for RunnerAuthorizer {
    async fn decide(
        &self,
        request: &AuthorizationRequest<'_>,
        checks: &[Check],
    ) -> Result<Vec<Verdict>> {
        let runner = request
            .context
            .attribute::<Principal>()
            .is_some_and(|principal| principal.subject.starts_with("runner-"));
        Ok(checks
            .iter()
            .map(|_| {
                if runner {
                    Verdict::Allowed
                } else {
                    Verdict::Denied
                }
            })
            .collect())
    }
}
