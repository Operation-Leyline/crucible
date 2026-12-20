use std::sync::{Arc, OnceLock};

use crucible_auth::{JwtAuthenticator, McpAuthenticator, test_support::TestTokenIssuer};
use crucible_server_runtime_rust::{
    Crucible,
    mcp::{AuthorizationServerMetadata, McpConfig},
};
use serde_json::{Value, json};
use weather_service::MemoryCities;

pub const RESOURCE: &str = "https://api.example.com/mcp";
pub const SCOPE: &str = "weather/mcp";

pub fn issuer() -> &'static TestTokenIssuer {
    static ISSUER: OnceLock<TestTokenIssuer> = OnceLock::new();
    ISSUER.get_or_init(|| TestTokenIssuer::es256("https://issuer.example", "first").unwrap())
}

pub fn claims() -> Value {
    let mut claims = issuer().access_claims("person", "client");
    claims["aud"] = json!(RESOURCE);
    claims["scope"] = json!(SCOPE);
    claims
}

pub fn bearer(claims: &Value) -> String {
    format!("Bearer {}", issuer().mint(claims).unwrap())
}

pub fn authorization() -> McpAuthenticator {
    let verifier = JwtAuthenticator::with_jwks(
        issuer().access_config(vec!["client".into()]),
        issuer().jwks(),
    )
    .unwrap();
    McpAuthenticator::new(RESOURCE, vec![verifier], SCOPE).unwrap()
}

pub fn service(auth: McpAuthenticator) -> Crucible {
    weather_service::builder(Arc::new(MemoryCities::default()))
        .mcp(
            McpConfig::new()
                .allow_all_external()
                .authorization(auth)
                .authorization_server_metadata(AuthorizationServerMetadata::cognito(
                    "https://api.example.com",
                    "auth.example.com",
                )),
        )
        .build()
        .unwrap()
}

pub fn assert_challenge(header: &str, error: Option<&str>) {
    assert!(header.starts_with("Bearer "), "{header}");
    assert!(header.contains(r#"scope="weather/mcp""#), "{header}");
    assert!(header.contains(r#"resource_metadata="https://api.example.com/.well-known/oauth-protected-resource/mcp""#), "{header}");
    if let Some(code) = error {
        assert!(header.contains(&format!(r#"error="{code}""#)), "{header}");
    } else {
        assert!(!header.contains("error="), "{header}");
    }
}
