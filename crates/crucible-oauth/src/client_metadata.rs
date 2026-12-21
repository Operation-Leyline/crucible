use crate::DcrRegistrationRequest;
use serde::Deserialize;

/// On the wire a present auth method must be a string, including when the
/// standalone core's Option would otherwise deserialize JSON null as absent.
#[derive(Deserialize)]
pub(crate) struct ClientMetadata {
    #[cfg(feature = "cimd")]
    pub client_id: Option<String>,
    #[serde(default = "public_method")]
    token_endpoint_auth_method: String,
    #[serde(flatten)]
    registration: DcrRegistrationRequest,
}

fn public_method() -> String {
    "none".into()
}

impl ClientMetadata {
    pub fn into_registration(mut self) -> DcrRegistrationRequest {
        self.registration.token_endpoint_auth_method = Some(self.token_endpoint_auth_method);
        self.registration
    }
}
