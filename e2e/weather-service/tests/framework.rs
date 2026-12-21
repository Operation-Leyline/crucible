//! The framework, in process: direct invokes, the middleware chain and its
//! extension points, error translation, the service log. HTTP over a socket
//! is tools/test-e2e.sh's job.

use std::sync::{Arc, Mutex};

use crucible_server_runtime_rust::middlewares::{Fields, LogPolicy, LogSink, ServiceLog};
use crucible_server_runtime_rust::{
    Context, Crucible, ExceptionTranslator, InvokeProtocol, JsonProtocol, OperationMiddlewareExt,
    TypedInterceptor, before_fn, for_operation,
};
use serde_json::{Value, json};
use weather_service::weather;
use weather_service::weather as model;
use weather_service::{MemoryCities, Weather};

fn memory() -> Arc<MemoryCities> {
    Arc::new(MemoryCities::default())
}

fn service() -> Crucible {
    weather_service::service(memory())
}

async fn get(service: &Crucible, uri: &str) -> (u16, Value) {
    let request = axum::http::Request::get(uri)
        .body(axum::body::Body::empty())
        .unwrap();
    let response = service.handle(request).await;
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn direct_invokes_round_trip_through_the_chain() {
    let service = service();
    let created = service
        .invoke("CreateCity", json!({ "name": "Oslo" }))
        .await;
    let id = created["output"]["city"]["id"].as_str().unwrap().to_owned();
    let read = service.invoke("GetCity", json!({ "cityId": id })).await;
    assert_eq!(read["output"]["city"]["name"], "Oslo");

    let missing = service
        .invoke("GetCity", json!({ "cityId": "c-99999999" }))
        .await;
    assert_eq!(missing["error"]["__type"], "NotFoundError");
    assert_eq!(missing["error"]["resourceId"], "c-99999999");

    let invalid = service.invoke("GetCity", json!({ "cityId": "nope" })).await;
    assert_eq!(invalid["error"]["__type"], "ValidationError");
    assert_eq!(invalid["error"]["fieldList"][0]["path"], "cityId");

    let unknown = service.invoke("Teleport", json!({})).await;
    assert_eq!(unknown["error"]["__type"], "ValidationError");
    assert_eq!(unknown["error"]["reason"], "unknownOperation");
}

#[tokio::test]
async fn an_unknown_route_is_the_standard_validation_error() {
    let (status, body) = get(&service(), "/nowhere").await;
    assert_eq!(status, 400);
    assert_eq!(body["__type"], "ValidationError");
    assert_eq!(body["reason"], "unknownOperation");
}

#[tokio::test]
async fn trailing_slashes_match_but_empty_interior_segments_do_not() {
    let service = service();
    for uri in ["//cities", "/cities//c-00000001"] {
        let (status, body) = get(&service, uri).await;
        assert_eq!(status, 400, "{uri}: {body}");
        assert_eq!(body["reason"], "unknownOperation", "{uri}: {body}");
    }
    for uri in ["/cities", "/cities/", "/%63ities/"] {
        let (status, _) = get(&service, uri).await;
        assert_eq!(status, 200, "{uri}");
    }
    let (status, body) = get(&service, "/cities/c-00000001/").await;
    assert_eq!(status, 404);
    assert_eq!(body["__type"], "NotFoundError");
}

#[tokio::test]
async fn a_rejection_says_whether_the_request_was_malformed_or_broke_a_constraint() {
    let (_, broken) = get(&service(), "/cities/nope").await;
    assert_eq!(broken["reason"], "fieldValidationFailed", "{broken}");
    let (_, malformed) = get(&service(), "/cities?maxResults=many").await;
    assert_eq!(malformed["reason"], "cannotParse", "{malformed}");
}

#[derive(Debug)]
struct Database(&'static str);

impl std::fmt::Display for Database {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "database said: {}", self.0)
    }
}

impl std::error::Error for Database {}

fn failing(translator: ExceptionTranslator) -> Crucible {
    Crucible::builder(weather::operations(Arc::new(Weather::new(memory()))))
        .exception_translator(translator)
        .operation_middleware(
            before_fn(|_| Err(Database("password=hunter2").into())).only(&["Ping"]),
        )
        .protocol(JsonProtocol)
        .protocol(InvokeProtocol)
        .build()
        .unwrap()
}

#[tokio::test]
async fn an_internal_failure_never_reaches_the_caller() {
    let (status, body) = get(&failing(ExceptionTranslator::new()), "/ping").await;
    assert_eq!(status, 500);
    assert_eq!(body["__type"], "InternalFailure");
    assert!(!body.to_string().contains("hunter2"), "{body}");
}

#[tokio::test]
async fn the_exception_translator_maps_failures_to_modelled_errors() {
    let translator = ExceptionTranslator::new().translate(|error: &Database| {
        weather::ThrottlingError {
            message: format!("busy ({} chars hidden)", error.0.len()),
            retry_after: Some(1),
        }
        .into()
    });
    let (status, body) = get(&failing(translator), "/ping").await;
    assert_eq!(status, 429);
    assert_eq!(body["__type"], "ThrottlingError");
}

#[tokio::test]
async fn scoped_middleware_run_only_where_they_apply() {
    let service = failing(ExceptionTranslator::new());
    let (status, _) = get(&service, "/status").await;
    assert_eq!(status, 200, "the failing middleware is scoped to Ping");
}

#[derive(Clone, Default)]
struct Records(Arc<Mutex<Vec<Value>>>);

impl LogSink for Records {
    fn write(&self, record: &crucible_server_runtime_rust::middlewares::LogRecord<'_>) {
        self.0
            .lock()
            .unwrap()
            .push(serde_json::to_value(record).unwrap());
    }
}

#[tokio::test]
async fn the_service_log_writes_failures_by_default_and_more_where_asked() {
    let records = Records::default();
    let log = ServiceLog::errors_only()
        .operation::<weather::CreateCity>(
            LogPolicy::everything().output(Fields::Only(vec!["city"])),
        )
        .sink(records.clone());
    let service = Crucible::builder(weather::operations(Arc::new(Weather::new(memory()))))
        .middleware(log)
        .protocol(JsonProtocol)
        .protocol(InvokeProtocol)
        .build()
        .unwrap();

    service.invoke("Ping", json!({})).await;
    service
        .invoke("GetCity", json!({ "cityId": "c-00000042" }))
        .await;
    service
        .invoke("CreateCity", json!({ "name": "Bergen" }))
        .await;

    let records = records.0.lock().unwrap();
    assert_eq!(
        records.len(),
        2,
        "a successful Ping is not logged: {records:?}"
    );
    assert_eq!(records[0]["operation"], "GetCity");
    assert_eq!(records[0]["outcome"], "error");
    assert_eq!(records[0]["error"], "NotFoundError");
    assert_eq!(records[1]["operation"], "CreateCity");
    assert_eq!(records[1]["input"]["name"], "Bergen");
    assert_eq!(records[1]["output"]["city"]["name"], "Bergen");
}

struct SnapshotProbe(Arc<Mutex<Vec<bool>>>);

impl crucible_server_runtime_rust::Middleware for SnapshotProbe {
    fn complete(&self, job: &crucible_server_runtime_rust::Job, _: &axum::response::Response) {
        self.0.lock().unwrap().push(job.input_snapshot().is_some());
    }
}

#[tokio::test]
async fn replacing_an_input_logging_policy_releases_its_snapshot_request() {
    for (replacement, expected_snapshot) in [
        (LogPolicy::errors_only(), false),
        (LogPolicy::everything(), true),
    ] {
        let observed = Arc::new(Mutex::new(Vec::new()));
        let log = ServiceLog::errors_only()
            .operation_named("Ping", LogPolicy::everything())
            .operation_named("Ping", replacement)
            .sink(Records::default());
        let service = Crucible::builder(weather::operations(Arc::new(Weather::new(memory()))))
            .middleware(log)
            .middleware(SnapshotProbe(observed.clone()))
            .protocol(InvokeProtocol)
            .build()
            .unwrap();
        service.invoke("Ping", json!({})).await;
        assert_eq!(*observed.lock().unwrap(), [expected_snapshot]);
    }
}

struct Audit(Arc<Mutex<Vec<String>>>);

#[crucible_server_runtime_rust::async_trait]
impl TypedInterceptor<weather::GetCity> for Audit {
    async fn before(
        &self,
        input: &model::GetCityInput,
        context: &Context,
    ) -> crucible_server_runtime_rust::Result<()> {
        assert!(!context.request_id().is_empty());
        self.0.lock().unwrap().push(input.city_id.clone());
        Ok(())
    }
}

#[tokio::test]
async fn typed_interceptors_see_their_input() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let service = Crucible::builder(weather::operations(Arc::new(Weather::new(memory()))))
        .protocol(JsonProtocol)
        .protocol(InvokeProtocol)
        .interceptor(for_operation(Audit(seen.clone())))
        .build()
        .unwrap();
    service
        .invoke("GetCity", json!({ "cityId": "c-00000007" }))
        .await;
    service.invoke("Ping", json!({})).await;
    assert_eq!(*seen.lock().unwrap(), ["c-00000007"]);
}

struct TypedOutcomeProbe(Arc<Mutex<Vec<String>>>);

#[crucible_server_runtime_rust::async_trait]
impl TypedInterceptor<weather::GetCity> for TypedOutcomeProbe {
    fn prepare(
        &mut self,
        prepare: &crucible_server_runtime_rust::Prepare<'_>,
    ) -> Result<(), String> {
        let names: Vec<_> = prepare.operations().map(|op| op.name).collect();
        assert_eq!(names, ["GetCity"]);
        Ok(())
    }

    async fn before(
        &self,
        input: &model::GetCityInput,
        _: &Context,
    ) -> crucible_server_runtime_rust::Result<()> {
        self.0
            .lock()
            .unwrap()
            .push(format!("before:{}", input.city_id));
        Ok(())
    }

    async fn failed(&self, error: &crucible_server_runtime_rust::Error, _: &Context) {
        assert!(error.downcast_ref::<weather::NotFoundError>().is_some());
        self.0.lock().unwrap().push("failed".into());
    }

    async fn after(&self, output: Option<&model::GetCityOutput>, _: &Context) {
        self.0.lock().unwrap().push(if output.is_some() {
            "after:success".into()
        } else {
            "after:failure".into()
        });
    }
}

#[tokio::test]
async fn typed_interceptors_prepare_their_scope_and_observe_success_and_failure() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let service = weather_service::builder(memory())
        .interceptor(for_operation(TypedOutcomeProbe(seen.clone())))
        .build()
        .unwrap();
    let created = service.invoke("CreateCity", json!({"name":"Lima"})).await;
    let id = created["output"]["city"]["id"].as_str().unwrap();
    service.invoke("GetCity", json!({"cityId":id})).await;
    service
        .invoke("GetCity", json!({"cityId":"c-99999999"}))
        .await;
    service.invoke("GetCity", json!({"cityId":"invalid"})).await;
    service.invoke("Ping", json!({})).await;
    assert_eq!(
        *seen.lock().unwrap(),
        [
            format!("before:{id}"),
            "after:success".into(),
            "before:c-99999999".into(),
            "failed".into(),
            "after:failure".into(),
        ]
    );
}

#[tokio::test]
async fn a_service_split_across_types_names_what_it_left_out() {
    let weather = Arc::new(Weather::new(memory()));
    let missing = weather::builder()
        .ping(weather.clone())
        .get_city(weather)
        .build()
        .unwrap_err();
    assert!(missing.0.contains(&"CreateCity"), "{missing}");
}

#[tokio::test]
async fn lambda_answers_direct_invokes_and_http_events_alike() {
    let service = service();
    let invoked = crucible_server_runtime_rust::host::lambda_event(
        &service,
        json!({ "operation": "CreateCity", "input": { "name": "Lima" } }),
    )
    .await
    .unwrap();
    let id = invoked["output"]["city"]["id"].as_str().unwrap().to_owned();

    // An API Gateway HTTP API (payload 2.0) event, as a Function URL sends too.
    let event = json!({
        "version": "2.0",
        "routeKey": "$default",
        "rawPath": format!("/cities/{id}"),
        "rawQueryString": "",
        "headers": { "accept": "application/json" },
        "requestContext": {
            "accountId": "123456789012",
            "apiId": "api",
            "domainName": "example.test",
            "domainPrefix": "example",
            "http": { "method": "GET", "path": format!("/cities/{id}"), "protocol": "HTTP/1.1", "sourceIp": "192.0.2.1", "userAgent": "test" },
            "requestId": "id",
            "routeKey": "$default",
            "stage": "$default",
            "time": "04/Oct/2026:12:00:00 +0000",
            "timeEpoch": 1790000000000_i64
        },
        "isBase64Encoded": false,
        // Unrelated to crucible: only a string `operation` is a direct invoke.
        "operation": 42
    });
    let answered = crucible_server_runtime_rust::host::lambda_event(&service, event)
        .await
        .unwrap();
    assert_eq!(answered["statusCode"], 200, "{answered}");
    let body: Value = serde_json::from_str(answered["body"].as_str().unwrap()).unwrap();
    assert_eq!(body["city"]["name"], "Lima");
    assert!(
        answered["headers"]["x-request-id"].is_string(),
        "{answered}"
    );
}

#[tokio::test]
async fn a_rejected_request_carries_its_request_id_in_the_body_too() {
    let request = axum::http::Request::get("/cities/nope")
        .body(axum::body::Body::empty())
        .unwrap();
    let response = service().handle(request).await;
    assert_eq!(response.status(), 400);
    let header = response.headers()["x-request-id"]
        .to_str()
        .unwrap()
        .to_owned();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["requestId"], header.as_str(), "{body}");
}

#[tokio::test]
async fn a_strict_input_refuses_a_member_it_does_not_define() {
    let request = axum::http::Request::post("/cities")
        .header("content-type", "application/json")
        .body(axum::body::Body::from(r#"{"name":"Lima","nmae":"typo"}"#))
        .unwrap();
    let response = service().handle(request).await;
    assert_eq!(response.status(), 400);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["__type"], "ValidationError", "{body}");
    // The member is the client's text, so it is not repeated.
    assert_eq!(body["fieldList"][0]["path"], "[key]", "{body}");
    assert!(!body.to_string().contains("nmae"), "{body}");
}

#[tokio::test]
async fn unreadable_header_and_query_values_are_named_but_not_repeated() {
    let service = service();
    let create = axum::http::Request::post("/cities")
        .header("content-type", "application/json")
        .header("x-expected-revision", "hunter2")
        .body(axum::body::Body::from(r#"{"name":"Lima"}"#))
        .unwrap();
    let list = axum::http::Request::get("/cities?maxResults=hunter2")
        .body(axum::body::Body::empty())
        .unwrap();
    for (request, path) in [(create, "x-expected-revision"), (list, "maxResults")] {
        let response = service.handle(request).await;
        assert_eq!(response.status(), 400);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["fieldList"][0]["path"], path, "{body}");
        assert_eq!(
            body["fieldList"][0]["message"], "must be an integer",
            "{body}"
        );
        assert!(!body.to_string().contains("hunter2"), "{body}");
    }
}

#[tokio::test]
async fn an_operation_can_take_a_smaller_body_than_the_service() {
    let body = json!({ "name": "Lima", "clientToken": "x".repeat(80) }).to_string();
    let create = || {
        axum::http::Request::post("/cities")
            .header("content-type", "application/json")
            .body(axum::body::Body::from(body.clone()))
            .unwrap()
    };
    // An operation can override the service default, but cannot undo
    // an explicit admission limit, even before the first body read.
    for (cap, status) in [(None, 201), (Some(64), 400)] {
        let app = weather_service::builder(memory())
            .body_limit(32)
            .middleware(crucible_server_runtime_rust::raw_before_fn(move |job| {
                if let Some(limit) = cap {
                    job.select_body_limit(limit)?;
                    job.select_body_limit(1024)?;
                }
                Ok(())
            }))
            .operation_body_limit::<weather::CreateCity>(1024)
            .build()
            .unwrap();
        assert_eq!(app.handle(create()).await.status(), status);
    }
    let limited = weather_service::builder(memory())
        .operation_body_limit::<weather::CreateCity>(64)
        .build()
        .unwrap();
    let response = limited.handle(create()).await;
    assert_eq!(response.status(), 400);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let refused: Value = serde_json::from_slice(&bytes).unwrap();
    assert!(
        refused["message"]
            .as_str()
            .unwrap()
            .contains("larger than 64 bytes"),
        "{refused}"
    );

    let by_rule = weather_service::builder(memory())
        .body_limits(|op| op.readonly.then_some(16))
        .build()
        .unwrap();
    let response = by_rule.handle(create()).await;
    assert_eq!(response.status(), 201, "CreateCity is not read-only");
}

/// Reads the model's traits once, at build: the operation's tier and the
/// input members marked audited. Each request then looks its table up.
#[derive(Default)]
struct Audited {
    table: std::collections::HashMap<&'static str, (String, Vec<&'static str>)>,
    seen: Arc<Mutex<Vec<String>>>,
}

impl crucible_server_runtime_rust::OperationAwareMiddleware for Audited {
    fn prepare(
        &mut self,
        prepare: &crucible_server_runtime_rust::Prepare<'_>,
    ) -> Result<(), String> {
        for op in prepare.operations() {
            let tier = op
                .trait_as::<String>("example.weather#tier")
                .map_err(|error| format!("{}: bad tier: {error}", op.name))?;
            let audited: Vec<&'static str> = op
                .input
                .iter()
                .filter(|member| member.has_trait("example.weather#audited"))
                .map(|member| member.name)
                .collect();
            if let Some(tier) = tier {
                self.table.insert(op.name, (tier, audited));
            }
        }
        Ok(())
    }

    fn after<'a>(
        &'a self,
        job: &'a mut crucible_server_runtime_rust::OperationJob<'_>,
    ) -> crucible_server_runtime_rust::Hook<'a, ()> {
        let op = job.operation();
        if let Some(input) = job.input_snapshot()
            && let Some((tier, audited)) = self.table.get(op.name)
        {
            for member in audited {
                self.seen
                    .lock()
                    .unwrap()
                    .push(format!("{} {tier} {member}={}", op.name, input[*member]));
            }
        }
        crucible_server_runtime_rust::Hook::Ready(())
    }

    fn before<'a>(
        &'a self,
        job: &'a mut crucible_server_runtime_rust::OperationJob<'_>,
    ) -> crucible_server_runtime_rust::Hook<'a, crucible_server_runtime_rust::Result<()>> {
        job.snapshot_input();
        crucible_server_runtime_rust::Hook::Ready(Ok(()))
    }
}

#[tokio::test]
async fn middleware_read_operation_and_member_traits_once_at_build() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let service = weather_service::builder(memory())
        .operation_middleware(Audited {
            seen: seen.clone(),
            ..Audited::default()
        })
        .build()
        .unwrap();
    service
        .invoke("CreateCity", json!({ "name": "Lima" }))
        .await;
    service.invoke("Ping", json!({})).await;
    assert_eq!(*seen.lock().unwrap(), [r#"CreateCity write name="Lima""#]);
}

struct WantsNumericTier;

impl crucible_server_runtime_rust::OperationAwareMiddleware for WantsNumericTier {
    fn prepare(
        &mut self,
        prepare: &crucible_server_runtime_rust::Prepare<'_>,
    ) -> Result<(), String> {
        for op in prepare.operations() {
            op.trait_as::<u32>("example.weather#tier")
                .map_err(|_| format!("{}: example.weather#tier must be a number", op.name))?;
        }
        Ok(())
    }
}

#[tokio::test]
async fn a_middleware_refusing_the_model_fails_the_build() {
    let refused = weather_service::builder(memory())
        .operation_middleware(WantsNumericTier)
        .build()
        .err()
        .expect("the build fails");
    assert_eq!(
        refused,
        crucible_server_runtime_rust::BuildError::Prepare(
            "CreateCity: example.weather#tier must be a number".to_owned()
        )
    );
}

#[tokio::test]
async fn a_scoped_middleware_prepares_only_for_the_operations_it_runs_for() {
    // CreateCity's tier is text, but this middleware never runs for it.
    weather_service::builder(memory())
        .operation_middleware(WantsNumericTier.only(&["GetCity", "Ping"]))
        .build()
        .expect("the scope leaves CreateCity out");
}

#[tokio::test]
async fn an_inner_scope_cannot_widen_an_outer_one() {
    // The inner scope admits everything, CreateCity included; the outer one
    // leaves CreateCity out, so its text tier is never checked.
    weather_service::builder(memory())
        .operation_middleware(WantsNumericTier.when(|_| true).only(&["GetCity", "Ping"]))
        .build()
        .expect("the outer scope still leaves CreateCity out");
}
