/// The `requestContext.authorizer` an API Gateway WebSocket event carries,
/// set as an attribute of the context a Lambda message handler sees. The
/// host keeps no state between invocations, so this and the service's own
/// connection record are the ways to the principal a connect authenticated.
#[derive(Debug, Clone, PartialEq)]
pub struct ApiGatewayAuthorizer(pub serde_json::Value);
