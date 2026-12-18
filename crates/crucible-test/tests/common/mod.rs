//! The fixture every suite shares: the `tests/fixture/model` package,
//! compiled, and a hand-written Axum router that serves it the way a
//! generated server would, with faults a request can ask for.
#![allow(dead_code)]

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Request};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use crucible_ir::ir::Service;
use serde_json::{Value, json};
use std::sync::OnceLock;

/// The fixture model, lowered once per test binary.
pub fn service() -> Service {
    static SERVICE: OnceLock<Service> = OnceLock::new();
    SERVICE
        .get_or_init(|| {
            let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixture/model");
            crucible_lang::load_service(&dir).unwrap_or_else(|error| panic!("{error}"))
        })
        .clone()
}

/// `GetBook`'s answer for `b-0001`.
pub fn book() -> Value {
    json!({
        "id": "b-0001",
        "title": "Dune",
        "pages": 412,
        "rating": 4.5,
        "genre": "fiction",
        "tags": ["classic", "space"],
        "published": "1965-08-01T00:00:00Z",
        "cover": "AAEC",
        "shelf": { "floor": 2 },
        "notes": { "condition": "good" },
        "ratings": [5, null, 4],
        "extra": { "anything": [1, "two"] }
    })
}

/// Who a bearer token is, for the fixture router: `admin` may do anything,
/// `reader` may only read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Admin,
    Reader,
}

fn role(headers: &HeaderMap) -> Option<Role> {
    match headers.get("authorization")?.to_str().ok()? {
        "Bearer admin" => Some(Role::Admin),
        "Bearer reader" => Some(Role::Reader),
        _ => None,
    }
}

fn json_response(status: StatusCode, body: &Value) -> Response {
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn error(status: StatusCode, code: &str, body: Value) -> Response {
    let mut body = body;
    body["__type"] = Value::from(code);
    let mut response = json_response(status, &body);
    response
        .headers_mut()
        .insert("x-crucible-error", code.parse().unwrap());
    response
}

fn unauthenticated() -> Response {
    error(
        StatusCode::UNAUTHORIZED,
        "UnauthenticatedException",
        json!({ "message": "authentication is required" }),
    )
}

fn forbidden() -> Response {
    error(
        StatusCode::FORBIDDEN,
        "ForbiddenException",
        json!({ "message": "access is forbidden" }),
    )
}

/// The fault the request asks the router to commit, from `x-fault`.
fn fault(headers: &HeaderMap) -> &str {
    headers
        .get("x-fault")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
}

/// The book with the requested fault applied.
fn faulty_book(fault: &str) -> Value {
    let mut book = book();
    match fault {
        "extra-member" => book["isbn"] = json!("978-0441013593"),
        "null" => book["pages"] = Value::Null,
        "pattern" => book["id"] = json!("B-1"),
        "length" => book["title"] = json!(""),
        "range" => book["pages"] = json!(0),
        "type" => book["rating"] = json!("high"),
        "enum" => book["genre"] = json!("poetry"),
        "unique" => book["tags"] = json!(["a", "a"]),
        "timestamp" => book["published"] = json!("yesterday"),
        "union" => book["shelf"] = json!({ "floor": 1, "archive": {} }),
        "dense-null" => book["tags"] = json!(["a", null]),
        "missing" => {
            book.as_object_mut().unwrap().remove("title");
        }
        _ => {}
    }
    book
}

async fn health(headers: HeaderMap) -> Response {
    match fault(&headers) {
        "health-enum" => json_response(StatusCode::OK, &json!({ "status": "down" })),
        _ => json_response(StatusCode::OK, &json!({ "status": "ok" })),
    }
}

async fn get_book(Path(id): Path<String>, headers: HeaderMap) -> Response {
    if role(&headers).is_none() {
        return unauthenticated();
    }
    let fault = fault(&headers);
    match fault {
        "undeclared-error" => {
            return error(
                StatusCode::CONFLICT,
                "ConflictError",
                json!({ "message": "busy" }),
            );
        }
        "error-status" => {
            return error(
                StatusCode::GONE,
                "NotFoundError",
                json!({ "message": "gone" }),
            );
        }
        "error-missing-message" => {
            return error(StatusCode::NOT_FOUND, "NotFoundError", json!({}));
        }
        _ => {}
    }
    if id != "b-0001" {
        return error(
            StatusCode::NOT_FOUND,
            "NotFoundError",
            json!({ "message": "No such book", "resourceId": id }),
        );
    }
    let status = if fault == "status" {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    let mut response = json_response(status, &json!({ "book": faulty_book(fault) }));
    let revision = if fault == "header" { "three" } else { "3" };
    response
        .headers_mut()
        .insert("x-revision", revision.parse().unwrap());
    response
}

async fn list_books(headers: HeaderMap) -> Response {
    if role(&headers).is_none() {
        return unauthenticated();
    }
    json_response(
        StatusCode::OK,
        &json!({ "books": [book()], "nextToken": "page-2" }),
    )
}

async fn create_book(headers: HeaderMap) -> Response {
    match role(&headers) {
        None => unauthenticated(),
        Some(Role::Reader) => forbidden(),
        Some(Role::Admin) => json_response(StatusCode::CREATED, &json!({ "book": book() })),
    }
}

async fn update_book(headers: HeaderMap, Path(_id): Path<String>) -> Response {
    match role(&headers) {
        None => unauthenticated(),
        Some(Role::Reader) => forbidden(),
        Some(Role::Admin) => json_response(StatusCode::OK, &json!({ "book": book() })),
    }
}

async fn delete_book(headers: HeaderMap, Path(_id): Path<String>) -> Response {
    match role(&headers) {
        None => unauthenticated(),
        // The bug the parity suite catches: a reader may delete.
        Some(_) if fault(&headers) == "reader-deletes" => no_content(),
        Some(Role::Reader) => forbidden(),
        Some(Role::Admin) => no_content(),
    }
}

fn no_content() -> Response {
    Response::builder()
        .status(StatusCode::NO_CONTENT)
        .body(Body::empty())
        .unwrap()
}

async fn unknown(request: Request) -> Response {
    let _ = request;
    error(
        StatusCode::NOT_FOUND,
        "UnknownOperation",
        json!({ "message": "no operation serves this request" }),
    )
}

/// The fixture service, as a generated server would answer it.
pub fn router() -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/books", get(list_books).post(create_book))
        .route(
            "/books/{id}",
            get(get_book).patch(update_book).delete(delete_book),
        )
        .fallback(unknown)
}

/// A request to the fixture router.
pub fn request(method: &str, uri: &str, token: Option<&str>, fault: Option<&str>) -> Request {
    let mut builder = axum::http::Request::builder().method(method).uri(uri);
    if let Some(token) = token {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    if let Some(fault) = fault {
        builder = builder.header("x-fault", fault);
    }
    builder.body(Body::empty()).unwrap()
}
