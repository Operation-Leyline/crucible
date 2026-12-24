use crate::{DcrRegistrationRequest, OAuthError};
use serde::Deserialize;

/// On the wire a present auth method must be a string, including when the
/// standalone core's Option would otherwise deserialize JSON null as absent.
#[derive(Deserialize)]
pub(crate) struct ClientMetadata {
    #[cfg(feature = "cimd")]
    pub client_id: Option<String>,
    #[serde(default = "public_method")]
    token_endpoint_auth_method: String,
    /// Every method the client can use. ChatGPT publishes it beside a
    /// preference for `private_key_jwt`, and uses `none` with a server that
    /// advertises nothing else.
    token_endpoint_auth_methods_supported: Option<Vec<String>>,
    #[serde(flatten)]
    registration: DcrRegistrationRequest,
}

fn public_method() -> String {
    "none".into()
}

impl ClientMetadata {
    /// Register a public client only if the metadata itself says it can be
    /// one. The list decides when present, except that a client asking for a
    /// shared secret is refused rather than left without one.
    pub fn into_registration(mut self) -> Result<DcrRegistrationRequest, OAuthError> {
        let mut method = self.token_endpoint_auth_method;
        if let Some(methods) = self.token_endpoint_auth_methods_supported {
            if !methods.iter().any(|m| m == "none") {
                return Err(OAuthError::InvalidClientMetadata);
            }
            if !method.starts_with("client_secret_") {
                method = public_method();
            }
        }
        self.registration.token_endpoint_auth_method = Some(method);
        Ok(self.registration)
    }
}
