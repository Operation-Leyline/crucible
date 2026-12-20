use super::{Fixture, ISSUER, READ, RESOURCE, WRITE, refresh};
use async_trait::async_trait;
use crucible_auth::{
    AuthenticateResult, BearerTokenVerifier, OpaqueMcpAuthenticator, Principal, TokenKind,
};
use crucible_oauth::{
    AccessTokenRecord, GrantAuthorizer, GrantCheck, GrantRecord, OAuthTokenVerifier,
};
use crucible_server_runtime_rust::{
    __generated::service_info, Body, Crucible, Operations, ServiceInfo, mcp::McpConfig,
};
use futures_executor::block_on;
use http::{Request, request::Parts};

enum Policy {
    Allow,
    IdToken,
    Deny,
    Offline,
}
#[async_trait]
impl GrantAuthorizer for Policy {
    async fn check_grant(
        &self,
        grant: &GrantRecord,
        _access: &AccessTokenRecord,
        request: &Parts,
    ) -> GrantCheck {
        assert_eq!(request.uri.path(), "/mcp");
        match self {
            Self::Allow => GrantCheck::Allow(
                Principal::new(&grant.subject, ISSUER, TokenKind::Access)
                    .with_client_id(&grant.client_id)
                    .with_scopes(grant.scopes.clone()),
            ),
            Self::IdToken => {
                GrantCheck::Allow(Principal::new(&grant.subject, ISSUER, TokenKind::Id))
            }
            Self::Deny => GrantCheck::Deny,
            Self::Offline => GrantCheck::Unavailable(std::io::Error::other("offline").into()),
        }
    }
}

#[test]
fn verifier_rechecks_resource_policy_and_family_on_every_call() {
    block_on(async {
        let f = Fixture::new().await;
        let verify =
            |policy| OAuthTokenVerifier::new(f.store.clone(), policy).with_clock(f.clock.clone());
        let parts = Request::post("/mcp").body(()).unwrap().into_parts().0;
        let first = f.tokens().await;
        let current = f.core.refresh_token(refresh(&first)).await.unwrap();
        let token = &current.access_token;
        let verifier = verify(Policy::Allow);
        assert!(matches!(
            verifier.verify(token, RESOURCE, &parts).await,
            AuthenticateResult::Authenticated(_)
        ));
        assert!(matches!(
            verifier
                .verify(token, "https://other.example/mcp", &parts)
                .await,
            AuthenticateResult::Refused
        ));
        assert!(matches!(
            verify(Policy::Deny).verify(token, RESOURCE, &parts).await,
            AuthenticateResult::Refused
        ));
        assert!(matches!(
            verify(Policy::IdToken)
                .verify(token, RESOURCE, &parts)
                .await,
            AuthenticateResult::Refused
        ));
        assert!(matches!(
            verify(Policy::Offline)
                .verify(token, RESOURCE, &parts)
                .await,
            AuthenticateResult::Unavailable(_)
        ));
        assert!(f.core.refresh_token(refresh(&first)).await.is_err());
        assert!(matches!(
            verifier.verify(token, RESOURCE, &parts).await,
            AuthenticateResult::Refused
        ));
    })
}

#[test]
fn opaque_mcp_admission_uses_live_grant_and_narrowed_token_scopes() {
    static SERVICE: ServiceInfo = service_info(
        "test#Example",
        "1",
        Some(&[]),
        &[],
        &[],
        |_| None,
        None,
        None,
        None,
    );
    block_on(async {
        let f = Fixture::new().await;
        let app = |policy| {
            let verifier =
                OAuthTokenVerifier::new(f.store.clone(), policy).with_clock(f.clock.clone());
            let auth =
                OpaqueMcpAuthenticator::new(RESOURCE, verifier, [ISSUER], [READ, WRITE]).unwrap();
            Crucible::builder(Operations::builder(&SERVICE).build().unwrap())
                .on_rejection(|_| unreachable!("ping has no modelled input"))
                .mcp(
                    McpConfig::new()
                        .allowed_hosts(["api.example"])
                        .authorization(auth),
                )
                .build()
                .unwrap()
        };
        let request = |token: &str| {
            Request::post("/mcp")
                .header("host", "api.example")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::from(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#))
                .unwrap()
        };
        let first = f.tokens().await;
        let token = &first.access_token;
        let service = app(Policy::Allow);
        assert_eq!(service.handle(request(token)).await.status(), 200);
        assert_eq!(
            app(Policy::Offline).handle(request(token)).await.status(),
            503
        );
        assert_eq!(app(Policy::Deny).handle(request(token)).await.status(), 401);
        let mut req = refresh(&first);
        if let super::TokenRequest::RefreshToken { scope, .. } = &mut req {
            *scope = Some(READ.into())
        }
        let narrow = f.core.refresh_token(req).await.unwrap();
        assert_eq!(
            service.handle(request(&narrow.access_token)).await.status(),
            403
        );
        f.core.revoke(&narrow.access_token, None).await.unwrap();
        assert_eq!(service.handle(request(token)).await.status(), 401);
    })
}
