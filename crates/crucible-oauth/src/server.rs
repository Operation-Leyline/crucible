use crate::{
    AuthorizeRequest, ClientKind, ClientRecord, GrantAuthorizer, OAuthCore, OAuthError, OAuthStore,
    OAuthTokenVerifier, TokenRequest, client_metadata::ClientMetadata, crypto,
};
use crucible_server_runtime_rust::{
    Body, Context, FrameworkError, Hook, Job, Operations, Prepare, Protocol, ProtocolMatch,
    Resolution, Response,
    protocol::{Answers, Invocation},
};
use crucible_wire::text::percent_decode;
use http::{HeaderName, HeaderValue, Method, StatusCode, header, request::Parts};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::{net::SocketAddr, sync::Arc};
use url::Url;

const AUTHORIZE: &str = "/oauth/authorize";
const TOKEN: &str = "/oauth/token";
const REGISTER: &str = "/oauth/register";
const REVOKE: &str = "/oauth/revoke";
const LIMIT: usize = 16 * 1024;
const JSON: &str = "application/json";
const FORM: &str = "application/x-www-form-urlencoded";

/// Public-client OAuth endpoints. Keep a clone of the core for authenticated
/// console decisions. Registration and metadata fetching are opt-in.
pub struct OAuthServer<S> {
    core: Arc<OAuthCore<S>>,
    hosts: Option<Vec<String>>,
    origins: Vec<String>,
    dcr: bool,
    #[cfg(feature = "cimd")]
    cimd: Option<(crate::CimdPolicy, Arc<dyn crate::CimdStore>)>,
    metadata_path: String,
    metadata: String,
}

impl<S: OAuthStore> OAuthServer<S> {
    pub fn new(core: Arc<OAuthCore<S>>) -> Self {
        Self {
            core,
            hosts: None,
            origins: Vec::new(),
            dcr: false,
            #[cfg(feature = "cimd")]
            cimd: None,
            metadata_path: String::new(),
            metadata: String::new(),
        }
    }

    pub fn allowed_hosts(mut self, hosts: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.hosts = Some(hosts.into_iter().map(Into::into).collect());
        self
    }

    /// Permit browser POSTs and preflight for these exact origins.
    pub fn allowed_origins(mut self, origins: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.origins = origins.into_iter().map(Into::into).collect();
        self
    }

    pub fn enable_dcr(mut self) -> Self {
        self.dcr = true;
        self
    }

    #[cfg(feature = "cimd")]
    pub fn cimd(mut self, policy: crate::CimdPolicy) -> Self
    where
        S: crate::CimdStore,
    {
        self.cimd = Some((policy, self.core.store.clone()));
        self
    }

    pub fn token_verifier<A: GrantAuthorizer>(&self, authorizer: A) -> OAuthTokenVerifier<S, A> {
        OAuthTokenVerifier::new(self.core.store.clone(), authorizer)
            .with_clock(self.core.clock.clone())
    }

    async fn client(&self, id: &str) -> Result<ClientRecord, OAuthError> {
        #[cfg(feature = "cimd")]
        if let Some((policy, store)) = &self.cimd
            && id.starts_with("https://")
        {
            return policy
                .resolve(
                    store.as_ref(),
                    self.core.clock.as_ref(),
                    &self.core.config.native_callbacks,
                    id,
                )
                .await;
        }
        if !id.starts_with(crypto::CLIENT) {
            return Err(OAuthError::InvalidClient);
        }
        self.core
            .store
            .get_client(id, self.core.clock.now())
            .await?
            .filter(|c| c.kind == ClientKind::Dcr)
            .ok_or(OAuthError::InvalidClient)
    }

    fn admission(&self, job: &mut Job) -> Option<Response> {
        let req = job.request();
        let path = req.uri.path();
        if let Some(hosts) = &self.hosts
            && !single(req, header::HOST)
                .is_some_and(|host| hosts.iter().any(|h| h.eq_ignore_ascii_case(host)))
        {
            return Some(empty(StatusCode::FORBIDDEN));
        }
        if path == self.metadata_path {
            if req.method == Method::OPTIONS {
                job.context().set_attribute(PublicMetadata);
                return Some(crucible_server_runtime_rust::mcp::discovery_preflight());
            }
            if !matches!(req.method, Method::GET | Method::HEAD) {
                return Some(method_error("GET, HEAD, OPTIONS"));
            }
            // The runtime records the GET length before stripping HEAD bodies.
            job.context().set_attribute(PublicMetadata);
            return Some(
                http::Response::builder()
                    .header(header::CONTENT_TYPE, JSON)
                    .header(header::CACHE_CONTROL, "public, max-age=3600")
                    .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
                    .body(Body::from(self.metadata.clone()))
                    .unwrap(),
            );
        }
        if path == AUTHORIZE {
            return (req.method != Method::GET).then(|| method_error("GET"));
        }
        if req.headers.contains_key(header::ORIGIN) {
            let Some(origin) = single(req, header::ORIGIN)
                .filter(|o| self.origins.iter().any(|allowed| allowed == o))
            else {
                return Some(empty(StatusCode::FORBIDDEN));
            };
            job.context()
                .set_attribute(AllowedOrigin(HeaderValue::from_str(origin).unwrap()));
            if req.method == Method::OPTIONS {
                return Some(preflight(req));
            }
        }
        if req.method != Method::POST {
            return Some(
                if req.method == Method::OPTIONS && !self.origins.is_empty() {
                    empty(StatusCode::FORBIDDEN)
                } else {
                    method_error("POST")
                },
            );
        }
        let media = if path == REGISTER { JSON } else { FORM };
        if !single(req, header::CONTENT_TYPE).is_some_and(|v| {
            !v.contains(',')
                && v.split(';')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .eq_ignore_ascii_case(media)
        }) {
            return Some(json_response(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                json!({"error":"invalid_request","error_description":format!("Expected Content-Type {media}")}),
            ));
        }
        None
    }

    async fn handle(&self, job: &mut Job) -> Result<Response, OAuthError> {
        if job.request().uri.path() == AUTHORIZE {
            let query = job
                .request()
                .uri
                .query()
                .ok_or(OAuthError::InvalidRequest)?;
            let mut fields = params(query.as_bytes())?;
            // RFC 6749 section 3.3: there is no default scope, so the core
            // refuses an omitted one as invalid_scope after its other checks.
            if fields["scope"].is_null() {
                fields["scope"] = "".into();
            }
            let id = fields["client_id"]
                .as_str()
                .ok_or(OAuthError::InvalidClient)?;
            let client = self.client(id).await?;
            let result = match (
                fields["response_mode"].as_str(),
                AuthorizeRequest::deserialize(&fields),
            ) {
                (None | Some("query"), Ok(req)) => self.core.authorize_start(&client, req).await,
                _ => Err(OAuthError::InvalidRequest),
            };
            let location = match result {
                Ok(tx) => tx.redirect_url,
                Err(err) => {
                    // Only return errors to an independently verified callback.
                    // This also covers requests missing other required fields.
                    let callback = fields["redirect_uri"]
                        .as_str()
                        .ok_or(OAuthError::InvalidRedirectUri)?;
                    client.validate_callback(
                        id,
                        callback,
                        self.core.clock.now(),
                        &self.core.config.native_callbacks,
                    )?;
                    let mut url =
                        Url::parse(callback).map_err(|_| OAuthError::InvalidRedirectUri)?;
                    url.query_pairs_mut().append_pair("error", err.code());
                    if let Some(state) = fields["state"].as_str() {
                        if state.len() > 1024 {
                            return Err(OAuthError::InvalidRequest);
                        }
                        url.query_pairs_mut().append_pair("state", state);
                    }
                    url.query_pairs_mut()
                        .append_pair("iss", &self.core.config.issuer);
                    url
                }
            };
            return Ok(http::Response::builder()
                .status(StatusCode::FOUND)
                .header(header::LOCATION, location.as_str())
                .header(header::REFERRER_POLICY, "no-referrer")
                .body(Body::empty())
                .unwrap());
        }

        job.read_body()
            .await
            .map_err(|_| OAuthError::InvalidRequest)?;
        if job.request().uri.path() == REGISTER {
            if job.body().iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
                return Err(OAuthError::InvalidClientMetadata);
            }
            let metadata: ClientMetadata = serde_json::from_slice(job.body())
                .map_err(|_| OAuthError::InvalidClientMetadata)?;
            // Only the host's socket peer is trusted. Proxies and serverless
            // hosts can apply a more specific policy at the edge.
            let key = job
                .request()
                .extensions
                .get::<SocketAddr>()
                .map(|a| a.ip().to_string())
                .unwrap_or_else(|| "unknown".into());
            let registration = self
                .core
                .register_dcr(metadata.into_registration()?, &key)
                .await?;
            let mut response = json!(registration);
            if let Value::Object(fields) = &mut response
                && registration.client_name.is_none()
            {
                fields.remove("client_name");
            }
            return Ok(json_response(StatusCode::CREATED, response));
        }
        let form = params(job.body())?;
        if job.request().uri.path() == REVOKE {
            let token = form["token"]
                .as_str()
                .filter(|t| !t.is_empty())
                .ok_or(OAuthError::InvalidRequest)?;
            self.core.revoke(token, form["client_id"].as_str()).await?;
            return Ok(empty(StatusCode::OK));
        }
        match form["grant_type"].as_str() {
            None | Some("") => return Err(OAuthError::InvalidRequest),
            Some("authorization_code" | "refresh_token") => {}
            _ => return Err(OAuthError::UnsupportedGrantType),
        }
        let header_auth = job.request().headers.contains_key(header::AUTHORIZATION);
        let secret = form.get("client_secret").is_some();
        let assertion = form.get("client_assertion").is_some();
        if (header_auth && (secret || assertion)) || (secret && assertion) {
            return Err(OAuthError::InvalidRequest);
        }
        if header_auth {
            // RFC 6749 §5.2. Reflect only the scheme, never credentials.
            let scheme = single(job.request(), header::AUTHORIZATION)
                .and_then(|value| value.split_once(' '))
                .map(|(scheme, _)| scheme)
                .filter(|s| s.len() <= 64 && HeaderName::from_bytes(s.as_bytes()).is_ok())
                .ok_or(OAuthError::InvalidRequest)?;
            let mut response = error(StatusCode::UNAUTHORIZED, OAuthError::InvalidClient);
            let challenge = HeaderValue::from_str(&format!(r#"{scheme} realm="oauth""#))
                .map_err(|_| OAuthError::InvalidClient)?;
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, challenge);
            return Ok(response);
        }
        if secret || assertion {
            return Err(OAuthError::InvalidClient);
        }
        let request = serde_json::from_value(form).map_err(|_| OAuthError::InvalidRequest)?;
        let tokens = match request {
            TokenRequest::AuthorizationCode { .. } => self.core.exchange_code(request).await?,
            TokenRequest::RefreshToken { .. } => self.core.refresh_token(request).await?,
        };
        Ok(json_response(StatusCode::OK, json!(tokens)))
    }
}

impl<S: OAuthStore> Protocol for OAuthServer<S> {
    fn fallback(&self) -> bool {
        false
    }
    fn current_version_only(&self, req: &Parts) -> bool {
        self.owns(req)
    }
    fn owns(&self, req: &Parts) -> bool {
        let path = req.uri.path();
        (matches!(path, AUTHORIZE | TOKEN | REVOKE)
            || path == self.metadata_path
            || (self.dcr && path == REGISTER))
            && req.extensions.get::<Invocation>().is_none()
    }

    fn prepare(&mut self, _: &Prepare<'_>) -> Result<(), String> {
        let config = &self.core.config;
        let issuer = Url::parse(&config.issuer).map_err(|_| "Invalid OAuth issuer")?;
        for url in [&issuer, &config.consent_url] {
            if url.scheme() != "https"
                || !url.username().is_empty()
                || url.password().is_some()
                || url.fragment().is_some()
            {
                return Err(
                    "OAuth issuer and consent URLs must use HTTPS without credentials or fragments"
                        .into(),
                );
            }
        }
        if issuer.query().is_some()
            || (issuer.as_str() != config.issuer
                && issuer.as_str() != format!("{}/", config.issuer))
            || config.consent_url.query_pairs().any(|(k, _)| k == "tx")
        {
            return Err(
                "Use a canonical OAuth issuer without query and a consent URL without tx".into(),
            );
        }
        self.metadata_path = format!(
            "/.well-known/oauth-authorization-server{}",
            issuer.path().trim_end_matches('/')
        );
        let origin = issuer.origin().ascii_serialization();
        let mut doc = json!({
            "issuer":config.issuer, "authorization_endpoint":format!("{origin}{AUTHORIZE}"),
            "token_endpoint":format!("{origin}{TOKEN}"), "revocation_endpoint":format!("{origin}{REVOKE}"),
            "response_modes_supported":["query"],
            "response_types_supported":["code"], "grant_types_supported":["authorization_code","refresh_token"],
            "code_challenge_methods_supported":["S256"], "token_endpoint_auth_methods_supported":["none"],
            "revocation_endpoint_auth_methods_supported": ["none"],
            "authorization_response_iss_parameter_supported":true,
        });
        if !config.scopes.is_empty() {
            doc["scopes_supported"] = json!(config.scopes);
        }
        if self.dcr {
            doc["registration_endpoint"] = json!(format!("{origin}{REGISTER}"));
        }
        #[cfg(feature = "cimd")]
        if self.cimd.is_some() {
            doc["client_id_metadata_document_supported"] = json!(true);
        }
        self.metadata = doc.to_string();
        Ok(())
    }

    fn admit<'a>(&'a self, job: &'a mut Job) -> Hook<'a, crucible_server_runtime_rust::Result<()>> {
        if let Some(response) = self.admission(job) {
            job.respond(response);
        } else if let Err(err) = job.select_body_limit(LIMIT) {
            return Hook::Ready(Err(err));
        }
        Hook::Ready(Ok(()))
    }

    fn identify<'a>(
        &'a self,
        job: &'a mut Job,
        _: &'a Operations,
    ) -> Hook<'a, crucible_server_runtime_rust::Result<ProtocolMatch>> {
        if !self.owns(job.request()) {
            return Hook::Ready(Ok(ProtocolMatch::Declined));
        }
        Hook::wait(async move {
            let response = self
                .handle(job)
                .await
                .unwrap_or_else(|err| error(err.status(), err));
            job.respond(response);
            Ok(ProtocolMatch::Claimed(None))
        })
    }

    fn decode<'a>(&'a self, _: &'a mut Job) -> Hook<'a, crucible_server_runtime_rust::Result<()>> {
        Hook::Ready(Ok(()))
    }

    fn write(&self, job: &Job, _: &Answers<'_>) -> Response {
        match job.resolution() {
            Some(Resolution::Rejected(_)) => {
                error(StatusCode::BAD_REQUEST, OAuthError::InvalidRequest)
            }
            Some(Resolution::Framework(FrameworkError::Unauthenticated)) => {
                // Transport middleware can reject before any modeled operation
                // is selected. Mirror the runtime's default bearer challenge.
                let mut response = error(StatusCode::UNAUTHORIZED, OAuthError::InvalidRequest);
                response
                    .headers_mut()
                    .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
                response
            }
            Some(Resolution::Framework(FrameworkError::MethodNotAllowed { allowed })) => {
                let mut response =
                    error(StatusCode::METHOD_NOT_ALLOWED, OAuthError::InvalidRequest);
                if let Ok(value) = HeaderValue::from_str(&allowed.join(", ")) {
                    response.headers_mut().insert(header::ALLOW, value);
                }
                response
            }
            Some(Resolution::Framework(err)) if err.status() < 500 => error(
                StatusCode::from_u16(err.status()).unwrap(),
                OAuthError::InvalidRequest,
            ),
            _ => error(StatusCode::INTERNAL_SERVER_ERROR, OAuthError::ServerError),
        }
    }

    fn decorate_response(&self, response: &mut Response) {
        let context = Context::current();
        let headers = response.headers_mut();
        if let Some(AllowedOrigin(origin)) = context.attribute::<AllowedOrigin>() {
            headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
            headers.append(header::VARY, HeaderValue::from_static("Origin"));
        }
        if context.attribute::<PublicMetadata>().is_none() {
            headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
        }
    }
}

#[derive(Clone)]
struct PublicMetadata;

#[derive(Clone)]
struct AllowedOrigin(HeaderValue);

fn single(req: &Parts, name: HeaderName) -> Option<&str> {
    let mut values = req.headers.get_all(name).iter();
    let first = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(first)
}

fn preflight(req: &Parts) -> Response {
    if single(req, header::ACCESS_CONTROL_REQUEST_METHOD) != Some("POST")
        || req
            .headers
            .get_all(header::ACCESS_CONTROL_REQUEST_HEADERS)
            .iter()
            .any(|v| {
                v.to_str().map_or(true, |list| {
                    list.split(',')
                        .any(|name| !name.trim().eq_ignore_ascii_case("Content-Type"))
                })
            })
    {
        return empty(StatusCode::FORBIDDEN);
    }
    http::Response::builder()
        .status(StatusCode::NO_CONTENT)
        .header(header::ACCESS_CONTROL_ALLOW_METHODS, "POST, OPTIONS")
        .header(header::ACCESS_CONTROL_ALLOW_HEADERS, "Content-Type")
        .header(header::ACCESS_CONTROL_MAX_AGE, "600")
        .body(Body::empty())
        .unwrap()
}

fn params(bytes: &[u8]) -> Result<Value, OAuthError> {
    if bytes.len() > LIMIT {
        return Err(OAuthError::InvalidRequest);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| OAuthError::InvalidRequest)?;
    let mut map = Map::new();
    for pair in text.split('&').filter(|p| !p.is_empty()) {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        let decode = |s: &str| {
            percent_decode(s, true)
                .map(|v| v.into_owned())
                .map_err(|_| OAuthError::InvalidRequest)
        };
        if map
            .insert(decode(name)?, Value::String(decode(value)?))
            .is_some()
        {
            return Err(OAuthError::InvalidRequest);
        }
    }
    // RFC 6749 §§3.1 and 3.2. Empty values count for duplicate detection
    // before they are treated as omitted parameters.
    map.retain(|_, value| value != "");
    Ok(Value::Object(map))
}

fn empty(status: StatusCode) -> Response {
    http::Response::builder()
        .status(status)
        .body(Body::empty())
        .unwrap()
}
fn method_error(allow: &'static str) -> Response {
    let mut response = empty(StatusCode::METHOD_NOT_ALLOWED);
    response
        .headers_mut()
        .insert(header::ALLOW, HeaderValue::from_static(allow));
    response
}
fn json_response(status: StatusCode, value: Value) -> Response {
    http::Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, JSON)
        .body(Body::from(value.to_string()))
        .unwrap()
}
fn error(status: StatusCode, err: OAuthError) -> Response {
    json_response(status, json!({"error":err.code()}))
}

#[cfg(test)]
mod tests {
    use super::{FORM, OAuthServer};
    use crate::{
        MemoryOAuthStore, OAuthConfig, OAuthCore, crypto, memory_store::tests::unavailable,
    };
    use crucible_server_runtime_rust::{
        __generated::service_info, Body, Crucible, Operations, ServiceInfo,
    };
    use http::Request;
    use std::sync::Arc;

    fn service(store: Arc<MemoryOAuthStore>, issuer: &str) -> Crucible {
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
        let config = OAuthConfig::new(issuer, "https://console.example/consent".parse().unwrap());
        let oauth = OAuthServer::new(Arc::new(OAuthCore::new(store, config)))
            .allowed_hosts(["api.example:8443"]);
        Crucible::builder(Operations::builder(&SERVICE).build().unwrap())
            .on_rejection(|_| unreachable!())
            .protocol(oauth)
            .defaults()
            .build()
            .unwrap()
    }

    #[tokio::test]
    async fn issuer_path_and_disabled_registration_do_not_claim_other_routes() {
        let app = service(
            Arc::new(MemoryOAuthStore::default()),
            "https://api.example:8443/tenant/",
        );
        for (path, status) in [
            ("/.well-known/oauth-authorization-server/tenant", 200),
            ("/.well-known/oauth-authorization-server", 404),
            ("/oauth/register", 404),
            ("/oauth/token", 405),
            ("/oauth/token/", 404),
        ] {
            let req = Request::get(path)
                .header("host", "API.EXAMPLE:8443")
                .body(Body::empty())
                .unwrap();
            assert_eq!(app.handle(req).await.status(), status, "{path}");
        }
    }

    #[tokio::test]
    async fn admission_rejects_ambiguous_headers_and_revocation_surfaces_store_outage() {
        let app = service(unavailable(), "https://api.example:8443");
        let token = crypto::generate(crypto::ACCESS).unwrap();
        let post = || Request::post("/oauth/revoke").header("content-type", FORM);
        let host = "api.example:8443";
        for (req, status) in [
            (post(), 403),
            (post().header("host", host).header("host", host), 403),
            (
                post().header("host", host).header("content-type", FORM),
                415,
            ),
            (post().header("host", host), 503),
        ] {
            let req = req.body(Body::from(format!("token={token}"))).unwrap();
            let res = app.handle(req).await;
            assert_eq!(res.status(), status);
            assert_eq!(res.headers()["cache-control"], "no-store");
        }
    }
}
