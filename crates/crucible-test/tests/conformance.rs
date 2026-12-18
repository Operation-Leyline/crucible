//! The conformance check fails closed: each rule of the model it reads
//! refuses a response that breaks it, through the pure API and through the
//! layer in front of a router.

mod common;

use axum::http::{HeaderMap, HeaderValue, StatusCode};
use common::{book, request, router, service};
use crucible_test::conformance::{
    ConformanceLayer, Contract, FindingKind, Recorder, enforce, enforce_layer,
};
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;

fn contract() -> Contract {
    Contract::new(service()).expect("the fixture's patterns compile")
}

fn kinds(findings: &[crucible_test::conformance::Finding]) -> Vec<FindingKind> {
    findings.iter().map(|finding| finding.kind).collect()
}

fn revision() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("x-revision", HeaderValue::from_static("3"));
    headers
}

fn get_book(body: &Value) -> Vec<crucible_test::conformance::Finding> {
    contract().check(
        "GET",
        "/books/b-0001",
        StatusCode::OK,
        &revision(),
        body.to_string().as_bytes(),
    )
}

/// The book with `member` replaced by `value`, or removed on `None`.
fn book_with(member: &str, value: Option<Value>) -> Vec<crucible_test::conformance::Finding> {
    let mut book = book();
    match value {
        Some(value) => book[member] = value,
        None => {
            book.as_object_mut().unwrap().remove(member);
        }
    }
    get_book(&json!({ "book": book }))
}

/// Exactly one finding, of `kind`, at a path containing `at`.
fn only(findings: Vec<crucible_test::conformance::Finding>, kind: FindingKind, at: &str) {
    assert_eq!(findings.len(), 1, "{findings:#?}");
    assert_eq!(findings[0].kind, kind, "{findings:#?}");
    assert!(findings[0].at.contains(at), "{findings:#?}");
}

#[test]
fn a_modelled_success_conforms() {
    assert_eq!(get_book(&json!({ "book": book() })), vec![]);
}

#[test]
fn routes_pick_the_operation_by_method_and_path() {
    let contract = contract();
    let name = |method, target| {
        contract
            .operation(method, target)
            .map(|op| op.name().to_owned())
    };
    assert_eq!(name("GET", "/books/b-1"), Some("GetBook".into()));
    assert_eq!(name("HEAD", "/books/b-1"), Some("GetBook".into()));
    assert_eq!(name("GET", "/books/"), Some("ListBooks".into()));
    assert_eq!(name("GET", "/books?maxResults=2"), Some("ListBooks".into()));
    assert_eq!(name("DELETE", "/books/b-1"), Some("DeleteBook".into()));
    assert_eq!(name("PUT", "/books/b-1"), None);
    assert_eq!(name("GET", "/books/b-1/extra"), None);
}

#[test]
fn every_value_rule_is_enforced() {
    let cases = [
        ("pages", Some(Value::Null), FindingKind::UnexpectedNull),
        ("id", Some(json!("B-1")), FindingKind::Pattern),
        ("title", Some(json!("")), FindingKind::Length),
        ("title", Some(json!("x".repeat(101))), FindingKind::Length),
        ("pages", Some(json!(0)), FindingKind::Range),
        ("pages", Some(json!(3_000_000_000_i64)), FindingKind::Type),
        ("pages", Some(json!(1.5)), FindingKind::Type),
        ("rating", Some(json!(5.5)), FindingKind::Range),
        ("rating", Some(json!("high")), FindingKind::Type),
        ("genre", Some(json!("poetry")), FindingKind::Enum),
        ("tags", Some(json!(["a", "a"])), FindingKind::UniqueItems),
        (
            "tags",
            Some(json!(["a", "b", "c", "d"])),
            FindingKind::Length,
        ),
        (
            "tags",
            Some(json!(["a", null])),
            FindingKind::UnexpectedNull,
        ),
        ("tags", Some(json!("a")), FindingKind::Type),
        ("published", Some(json!("yesterday")), FindingKind::Type),
        ("published", Some(json!(1_700_000_000)), FindingKind::Type),
        ("cover", Some(json!("not base64!")), FindingKind::Type),
        (
            "cover",
            Some(json!("AAAAAAAAAAAAAAAAAAAAAAAA")),
            FindingKind::Length,
        ),
        (
            "shelf",
            Some(json!({ "floor": 1, "archive": {} })),
            FindingKind::Union,
        ),
        ("shelf", Some(json!({ "basement": 1 })), FindingKind::Union),
        ("shelf", Some(json!({ "archive": 1 })), FindingKind::Type),
        ("notes", Some(json!({ "a": 1 })), FindingKind::Type),
        (
            "notes",
            Some(json!({ "a": null })),
            FindingKind::UnexpectedNull,
        ),
        ("title", None, FindingKind::MissingMember),
        ("isbn", Some(json!("x")), FindingKind::UndeclaredMember),
    ];
    for (member, value, kind) in cases {
        let findings = book_with(member, value.clone());
        assert_eq!(
            kinds(&findings),
            vec![kind],
            "{member} = {value:?}: {findings:#?}"
        );
        assert!(
            findings[0].at.starts_with(&format!("body/book/{member}")),
            "{findings:#?}"
        );
    }
}

#[test]
fn sparse_lists_hold_null_and_unions_take_unit_arms() {
    assert_eq!(book_with("ratings", Some(json!([null, 1]))), vec![]);
    assert_eq!(book_with("shelf", Some(json!({ "archive": {} }))), vec![]);
    assert_eq!(book_with("extra", Some(json!(null))).len(), 1);
    assert_eq!(book_with("extra", Some(json!([1, { "a": null }]))), vec![]);
}

#[test]
fn a_clearable_input_member_may_be_null_and_no_other() {
    let contract = contract();
    let update = |input: Value| contract.check_input("UpdateBook", &input);
    assert_eq!(
        update(json!({ "bookId": "b-0001", "subtitle": null })),
        vec![]
    );
    assert_eq!(
        update(json!({ "bookId": "b-0001", "subtitle": "x" })),
        vec![]
    );
    only(
        update(json!({ "bookId": null })),
        FindingKind::UnexpectedNull,
        "input/bookId",
    );
    only(
        update(json!({ "subtitle": "x" })),
        FindingKind::MissingMember,
        "input/bookId",
    );
    only(
        update(json!({ "bookId": "x" })),
        FindingKind::Pattern,
        "input/bookId",
    );
    only(update(json!([])), FindingKind::Type, "input");
    only(
        contract.check_input("CreateBook", &json!({ "title": null })),
        FindingKind::UnexpectedNull,
        "input/title",
    );
    // A response never carries a null, clearable or not.
    only(
        contract.check(
            "PATCH",
            "/books/b-0001",
            StatusCode::OK,
            &HeaderMap::new(),
            json!({ "book": null }).to_string().as_bytes(),
        ),
        FindingKind::UnexpectedNull,
        "body/book",
    );
    assert_eq!(contract.check_input("Health", &json!({})), vec![]);
    only(
        contract.check_input("Nope", &json!({})),
        FindingKind::UnknownOperation,
        "",
    );
}

#[test]
fn status_headers_and_body_presence_are_the_operations() {
    let contract = contract();
    let body = json!({ "book": book() }).to_string();
    only(
        contract.check(
            "GET",
            "/books/b-0001",
            StatusCode::CREATED,
            &revision(),
            body.as_bytes(),
        ),
        FindingKind::Status,
        "",
    );
    let mut headers = HeaderMap::new();
    headers.insert("x-revision", HeaderValue::from_static("three"));
    only(
        contract.check(
            "GET",
            "/books/b-0001",
            StatusCode::OK,
            &headers,
            body.as_bytes(),
        ),
        FindingKind::Type,
        "header X-Revision",
    );
    // A header member in the body is carried in the wrong place.
    let doubled = json!({ "book": book(), "revision": 3 }).to_string();
    only(
        contract.check(
            "GET",
            "/books/b-0001",
            StatusCode::OK,
            &revision(),
            doubled.as_bytes(),
        ),
        FindingKind::UndeclaredMember,
        "body/revision",
    );
    // DeleteBook answers 204 with nothing.
    assert_eq!(
        contract.check(
            "DELETE",
            "/books/b-0001",
            StatusCode::NO_CONTENT,
            &HeaderMap::new(),
            b""
        ),
        vec![]
    );
    only(
        contract.check(
            "DELETE",
            "/books/b-0001",
            StatusCode::NO_CONTENT,
            &HeaderMap::new(),
            b"{\"a\":1}",
        ),
        FindingKind::Body,
        "body",
    );
    // A HEAD answer carries no body to check.
    assert_eq!(
        contract.check("HEAD", "/books/b-0001", StatusCode::OK, &revision(), b""),
        vec![]
    );
    only(
        contract.check("GET", "/books/b-0001", StatusCode::OK, &revision(), b"[]"),
        FindingKind::Body,
        "body",
    );
}

#[test]
fn list_headers_split_as_the_runtime_frames_them() {
    let body = json!({ "book": book() }).to_string();
    let check = |name: &'static str, value: &'static str| {
        let mut headers = revision();
        headers.insert(name, HeaderValue::from_static(value));
        contract().check(
            "GET",
            "/books/b-0001",
            StatusCode::OK,
            &headers,
            body.as_bytes(),
        )
    };
    // An HTTP date holds a comma, so the runtime writes the dates unquoted
    // and every second comma separates two of them.
    let dates = "Mon, 16 Dec 2019 23:48:18 GMT, Tue, 17 Dec 2019 23:48:18 GMT";
    assert_eq!(check("x-printings", dates), vec![]);
    only(
        check("x-printings", "Mon, 16 Dec 2019 23:48:18 GMT, 2019-12-17"),
        FindingKind::Type,
        "header X-Printings/1",
    );
    only(
        check(
            "x-printings",
            "Mon, 16 Dec 2019 23:48:18 GMT, Mon, 16 Dec 2019 23:48:18 GMT, \
             Mon, 16 Dec 2019 23:48:18 GMT, Mon, 16 Dec 2019 23:48:18 GMT, \
             Mon, 16 Dec 2019 23:48:18 GMT",
        ),
        FindingKind::Length,
        "header X-Printings",
    );
    // Dates written quoted, as `join_header` quotes any item with a comma,
    // split on the quotes instead.
    let quoted = r#""Mon, 16 Dec 2019 23:48:18 GMT", "Tue, 17 Dec 2019 23:48:18 GMT""#;
    assert_eq!(check("x-printings", quoted), vec![]);
    only(
        check(
            "x-printings",
            concat!(
                r#""Mon, 16 Dec 2019 23:48:18 GMT", "Mon, 16 Dec 2019 23:48:18 GMT", "#,
                r#""Mon, 16 Dec 2019 23:48:18 GMT", "Mon, 16 Dec 2019 23:48:18 GMT", "#,
                r#""Mon, 16 Dec 2019 23:48:18 GMT""#,
            ),
        ),
        FindingKind::Length,
        "header X-Printings",
    );
    // Other items are quoted when they hold a comma or a quote: one item.
    assert_eq!(
        check("x-labels", r#"fiction, "a, b", "say \"hi\"""#),
        vec![]
    );
    only(
        check("x-labels", r#""a, b", c, d, e"#),
        FindingKind::Length,
        "header X-Labels",
    );
    only(
        check("x-labels", r#""a, b", "a, b""#),
        FindingKind::UniqueItems,
        "header X-Labels",
    );
}

fn error_headers(code: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("x-crucible-error", code.parse().unwrap());
    headers
}

#[test]
fn errors_are_the_ones_the_operation_declares() {
    let contract = contract();
    let check = |status: u16, code: &str, body: Value| {
        contract.check(
            "GET",
            "/books/b-0002",
            StatusCode::from_u16(status).unwrap(),
            &error_headers(code),
            body.to_string().as_bytes(),
        )
    };
    let missing =
        json!({ "__type": "NotFoundError", "message": "No such book", "resourceId": "b-0002" });
    assert_eq!(check(404, "NotFoundError", missing.clone()), vec![]);
    // The service's validation error is every operation's.
    let invalid = json!({ "message": "bad", "reason": "fieldValidationFailed" });
    assert_eq!(check(400, "ValidationError", invalid), vec![]);
    only(
        check(410, "NotFoundError", missing),
        FindingKind::Status,
        "",
    );
    only(
        check(404, "NotFoundError", json!({})),
        FindingKind::MissingMember,
        "body/message",
    );
    only(
        check(409, "ConflictError", json!({ "message": "busy" })),
        FindingKind::UndeclaredError,
        "",
    );
    only(
        check(
            400,
            "ValidationError",
            json!({ "message": "bad", "reason": "tired" }),
        ),
        FindingKind::Enum,
        "body/reason",
    );
    // The body's code alone names the error, without the header.
    assert_eq!(
        contract.check(
            "GET",
            "/books/b-0002",
            StatusCode::NOT_FOUND,
            &HeaderMap::new(),
            json!({ "__type": "NotFoundError", "message": "m" })
                .to_string()
                .as_bytes(),
        ),
        vec![]
    );
    only(
        contract.check(
            "GET",
            "/books/b-0002",
            StatusCode::NOT_FOUND,
            &HeaderMap::new(),
            b"{}",
        ),
        FindingKind::Body,
        "",
    );
}

#[test]
fn framework_errors_conform_unless_turned_off() {
    let unauthenticated =
        json!({ "__type": "UnauthenticatedException", "message": "authentication is required" });
    let check = |contract: &Contract, status: u16| {
        contract.check(
            "GET",
            "/books/b-0001",
            StatusCode::from_u16(status).unwrap(),
            &error_headers("UnauthenticatedException"),
            unauthenticated.to_string().as_bytes(),
        )
    };
    assert_eq!(check(&contract(), 401), vec![]);
    only(check(&contract(), 403), FindingKind::Status, "");
    only(
        check(&contract().allow_framework_errors(false), 401),
        FindingKind::UndeclaredError,
        "",
    );
    // An unrouted request's errors: the framework's, or the service's own.
    let contract = contract();
    assert_eq!(
        contract.check(
            "GET",
            "/nowhere",
            StatusCode::NOT_FOUND,
            &error_headers("UnknownOperation"),
            br#"{"__type":"UnknownOperation","message":"no operation serves this request"}"#,
        ),
        vec![]
    );
    assert_eq!(
        contract.check(
            "GET",
            "/nowhere",
            StatusCode::BAD_REQUEST,
            &error_headers("ValidationError"),
            br#"{"message":"no operation","reason":"unknownOperation"}"#,
        ),
        vec![]
    );
    only(
        contract.check("GET", "/nowhere", StatusCode::OK, &HeaderMap::new(), b"{}"),
        FindingKind::Unrouted,
        "",
    );
}

#[test]
fn an_operation_can_be_checked_by_name() {
    let contract = contract();
    let body = json!({ "status": "ok" }).to_string();
    assert_eq!(
        contract.check_operation("Health", StatusCode::OK, &HeaderMap::new(), body.as_bytes()),
        vec![]
    );
    only(
        contract.check_operation("Nope", StatusCode::OK, &HeaderMap::new(), b""),
        FindingKind::UnknownOperation,
        "",
    );
}

#[test]
fn a_compiled_snapshot_loads_like_the_service() {
    let text = crucible_ir::snapshot::write_contract(&service(), "test");
    let contract = Contract::from_snapshot(&text).unwrap();
    assert_eq!(
        contract.check(
            "GET",
            "/books/b-0001",
            StatusCode::OK,
            &revision(),
            json!({ "book": book() }).to_string().as_bytes()
        ),
        vec![]
    );
    assert!(Contract::from_snapshot("{}").is_err());
}

#[cfg(feature = "package")]
#[test]
fn a_package_directory_loads() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixture/model");
    let contract = Contract::from_package(&dir).unwrap();
    assert_eq!(contract.service().operations.len(), 6);
    assert!(Contract::from_package(dir.join("missing")).is_err());
}

async fn send(app: &axum::Router, method: &str, uri: &str, fault: Option<&str>) -> StatusCode {
    app.clone()
        .oneshot(request(method, uri, Some("admin"), fault))
        .await
        .unwrap()
        .status()
}

#[tokio::test]
async fn the_layer_records_every_response_outside_the_model() {
    let recorder = Recorder::new();
    let app = router().layer(ConformanceLayer::new(contract()).recording(&recorder));
    for (method, uri) in [
        ("GET", "/health"),
        ("GET", "/books/b-0001"),
        ("GET", "/books/b-0002"),
        ("GET", "/books"),
        ("POST", "/books"),
        ("PATCH", "/books/b-0001"),
        ("DELETE", "/books/b-0001"),
        ("GET", "/nowhere"),
    ] {
        send(&app, method, uri, None).await;
    }
    recorder.assert_clean();
    let faults = [
        ("extra-member", FindingKind::UndeclaredMember),
        ("null", FindingKind::UnexpectedNull),
        ("pattern", FindingKind::Pattern),
        ("length", FindingKind::Length),
        ("range", FindingKind::Range),
        ("type", FindingKind::Type),
        ("enum", FindingKind::Enum),
        ("unique", FindingKind::UniqueItems),
        ("timestamp", FindingKind::Type),
        ("union", FindingKind::Union),
        ("dense-null", FindingKind::UnexpectedNull),
        ("missing", FindingKind::MissingMember),
        ("status", FindingKind::Status),
        ("header", FindingKind::Type),
        ("undeclared-error", FindingKind::UndeclaredError),
        ("error-status", FindingKind::Status),
        ("error-missing-message", FindingKind::MissingMember),
    ];
    for (fault, kind) in faults {
        // The response still reaches the client, body intact.
        let status = send(&app, "GET", "/books/b-0001", Some(fault)).await;
        assert!(status.as_u16() > 0);
        let violations = recorder.take();
        assert_eq!(violations.len(), 1, "{fault}: {violations:#?}");
        assert_eq!(
            kinds(&violations[0].findings),
            vec![kind],
            "{fault}: {}",
            violations[0]
        );
        assert_eq!(violations[0].target, "/books/b-0001");
    }
}

#[tokio::test]
async fn the_layer_passes_the_body_through_unchanged() {
    let app = router().layer(enforce_layer(contract()));
    let response = app
        .oneshot(request("GET", "/books/b-0001", Some("admin"), None))
        .await
        .unwrap();
    assert_eq!(response.headers()["x-revision"], "3");
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body, json!({ "book": book() }));
}

#[tokio::test]
#[should_panic(expected = "outside the model")]
async fn the_layer_panics_by_default() {
    let app = router().layer(enforce_layer(contract()));
    send(&app, "GET", "/health", Some("health-enum")).await;
}

#[tokio::test]
#[should_panic(expected = "is not a value of HealthStatus")]
async fn the_from_fn_middleware_panics_too() {
    let app = router().layer(axum::middleware::from_fn_with_state(
        Arc::new(contract()),
        enforce,
    ));
    send(&app, "GET", "/health", Some("health-enum")).await;
}
