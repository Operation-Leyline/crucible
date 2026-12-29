use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crucible_wire::__generated::{error_info, operation_info, service_info};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{PageTokens, binding};
use crate::error::ModelledError;
use crate::operation::{
    AuthScheme, ErrorInfo, Fault, Operation, OperationInfo, Pagination, PaginationMember,
    ServiceInfo,
};
use crate::validate::{Validate, Validator};
use crate::versioning::ApiVersion;
use crate::{BuildError, Crucible, InvokeProtocol, Operations};

static LIST: OperationInfo = operation_info(
    "t#List",
    "List",
    None,
    "POST",
    &[],
    &[],
    200,
    &[],
    &[],
    &[],
    true,
    false,
    false,
    None,
    &[],
);

fn classify<'a>(_: &'a (dyn std::error::Error + 'static)) -> Option<&'a dyn ModelledError> {
    None
}

static INVALID: ErrorInfo = error_info("t#Invalid", 400, Fault::Client, false, false, &[]);

/// The service's validation error.
#[derive(Debug)]
struct Invalid;

impl std::fmt::Display for Invalid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("invalid")
    }
}

impl std::error::Error for Invalid {}

impl ModelledError for Invalid {
    fn info(&self) -> &'static ErrorInfo {
        &INVALID
    }

    fn to_json(&self) -> Value {
        json!({})
    }
}

static SERVICE: ServiceInfo = service_info(
    "t#Service",
    "v1",
    None,
    &[&LIST],
    &[],
    classify,
    Some(|_| Box::new(Invalid)),
    None,
    None,
);

const fn pagination(input_token_map: bool) -> Option<Pagination> {
    bounded(input_token_map, None)
}

const fn bounded(input_token_map: bool, input_token_max_length: Option<u64>) -> Option<Pagination> {
    Some(Pagination {
        input_token: PaginationMember { name: "token" },
        page_size: None,
        input_token_map,
        input_token_max_length,
    })
}

/// An input whose token member holds whatever JSON it is sent.
#[derive(Serialize, Deserialize)]
struct Loose {
    token: Option<Value>,
}

/// An input whose JSON form is not an object, as no structure's is.
#[derive(Serialize, Deserialize)]
struct Bare(String);

impl Validate for Loose {
    fn validate(&self, _: &mut Validator) {}
}

impl Validate for Bare {
    fn validate(&self, _: &mut Validator) {}
}

struct StringToken;
impl Operation for StringToken {
    const INFO: &'static OperationInfo = &LIST;
    const PAGINATION: Option<Pagination> = pagination(false);
    type Input = Loose;
    type Output = Value;
}

/// A listing whose token member allows 2048 characters.
struct Bounded;
impl Operation for Bounded {
    const INFO: &'static OperationInfo = &LIST;
    const PAGINATION: Option<Pagination> = bounded(false, Some(2048));
    type Input = Loose;
    type Output = Value;
}

struct MapToken;
impl Operation for MapToken {
    const INFO: &'static OperationInfo = &LIST;
    const PAGINATION: Option<Pagination> = pagination(true);
    type Input = Loose;
    type Output = Value;
}

struct BareInput;
impl Operation for BareInput {
    const INFO: &'static OperationInfo = &LIST;
    const PAGINATION: Option<Pagination> = pagination(false);
    type Input = Bare;
    type Output = Value;
}

fn keys() -> super::PageKeys {
    super::PageKeys::new("k1", b"0123456789abcdef0123456789abcdef").unwrap()
}

fn tokens() -> PageTokens {
    PageTokens::new(keys(), |_| None).allow_anonymous()
}

/// A listing only authenticated callers reach.
struct Authenticated;
impl Operation for Authenticated {
    const INFO: &'static OperationInfo = &LIST;
    const PAGINATION: Option<Pagination> = pagination(false);
    const AUTH_SCHEMES: Option<&'static [AuthScheme]> = Some(&[AuthScheme::Bearer]);
    type Input = Loose;
    type Output = Value;
}

/// The caller named by the request's `x-caller` header.
fn header_caller(context: &crate::Context) -> Option<String> {
    context
        .headers()
        .get("x-caller")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

/// The service serving `O`, and whether its implementation ran.
fn service<O: Operation<Output = Value>>(
    tokens: PageTokens,
) -> (Result<Crucible, BuildError>, Arc<AtomicBool>) {
    let ran = Arc::new(AtomicBool::new(false));
    let operations = Operations::builder(&SERVICE)
        .add::<O, _, _>(ran.clone(), |ran, _| {
            ran.store(true, Ordering::Relaxed);
            std::future::ready(Ok(json!({})))
        })
        .build()
        .unwrap();
    let service = Crucible::builder(operations)
        .protocol(InvokeProtocol)
        .interceptor(tokens)
        .build();
    (service, ran)
}

fn refusal(tokens: PageTokens) -> String {
    match service::<StringToken>(tokens).0 {
        Err(BuildError::Prepare(why)) => why,
        Err(other) => panic!("{other}"),
        Ok(_) => panic!("built"),
    }
}

#[test]
fn a_lifetime_is_from_a_second_to_thirty_days() {
    for ttl in [
        Duration::ZERO,
        Duration::from_millis(999),
        Duration::from_secs(30 * 24 * 60 * 60 + 1),
        Duration::MAX,
    ] {
        let why = refusal(tokens().ttl(ttl));
        assert!(why.contains("from one second to 30 days"), "{why}");
    }
    for ttl in [
        Duration::from_secs(1),
        Duration::from_secs(30 * 24 * 60 * 60),
    ] {
        assert!(service::<StringToken>(tokens().ttl(ttl)).0.is_ok());
    }
}

#[test]
fn the_longest_token_must_fit_the_models_length() {
    // 4096-byte cursors make 5532-character tokens (key id `k1`).
    let default = tokens();
    assert_eq!(default.max_token_length(), 5532);
    let Err(BuildError::Prepare(why)) = service::<Bounded>(default).0 else {
        panic!("built");
    };
    assert!(
        why.starts_with("List: ")
            && why.contains("is 5532 characters")
            && why.contains("allows 2048")
            && why.contains("`PageTokens::max_cursor` to 1483"),
        "{why}"
    );
    // The remedy the message names is one that builds, and is the largest.
    let fit = tokens().cursor_capacity(2048).unwrap();
    assert_eq!(fit, 1483);
    let fitted = tokens().max_cursor(fit);
    assert!(fitted.max_token_length() <= 2048);
    assert!(service::<Bounded>(fitted).0.is_ok());
    assert!(tokens().max_cursor(fit + 1).max_token_length() > 2048);
    assert!(service::<Bounded>(tokens().max_cursor(fit + 1)).0.is_err());
    // An unbounded token member accepts any cursor cap.
    assert!(service::<StringToken>(tokens()).0.is_ok());
}

#[test]
fn a_cursor_cap_is_from_one_to_the_maximum() {
    for bytes in [0, 4097] {
        let why = refusal(tokens().max_cursor(bytes));
        assert!(why.contains("from 1 to 4096 bytes"), "{why}");
    }
    for bytes in [1, 4096] {
        assert!(service::<StringToken>(tokens().max_cursor(bytes)).0.is_ok());
    }
}

#[test]
fn an_operation_with_a_map_token_is_refused() {
    let Err(BuildError::Prepare(why)) = service::<MapToken>(tokens()).0 else {
        panic!("built");
    };
    assert!(
        why.starts_with("List: ") && why.contains("`token` is a map"),
        "{why}"
    );
}

static LIST_V1: OperationInfo = operation_info(
    "t#List",
    "List",
    None,
    "POST",
    &[],
    &[],
    200,
    &[],
    &[],
    &[],
    true,
    false,
    false,
    None,
    &[],
);

static RELEASE_V1: ServiceInfo = service_info(
    "t#Service",
    "v1",
    None,
    &[&LIST_V1],
    &[],
    classify,
    Some(|_| Box::new(Invalid)),
    None,
    None,
);

const V1: ApiVersion = ApiVersion::new(1, "v1");
static OLDER: [(ApiVersion, Option<&str>, &ServiceInfo); 1] = [(V1, None, &RELEASE_V1)];

/// v1's List, whose token was a map, kept by a handler of its own.
struct LegacyMapToken;
impl Operation for LegacyMapToken {
    const INFO: &'static OperationInfo = &LIST_V1;
    const PAGINATION: Option<Pagination> = pagination(true);
    type Input = Loose;
    type Output = Value;
}

#[test]
fn an_older_version_served_with_a_map_token_is_refused() {
    // The current List seals a string token; v1's, served by its own
    // handler, has a map, which the current entry does not show.
    let ok = |_: Arc<()>, _| std::future::ready(Ok(json!({})));
    let operations = Operations::builder(&SERVICE)
        .add::<StringToken, _, _>(Arc::new(()), ok)
        .versions(ApiVersion::new(2, "v2"), &OLDER)
        .add_legacy::<LegacyMapToken, _, _>(V1, &RELEASE_V1, Arc::new(()), ok)
        .add_versioned::<LegacyMapToken, LegacyMapToken>(V1, &[], Some((V1, "List v1")))
        .build()
        .unwrap();
    let built = Crucible::builder(operations)
        .protocol(InvokeProtocol)
        .interceptor(tokens())
        .build();
    let Err(BuildError::Prepare(why)) = built else {
        panic!("built");
    };
    assert!(
        why.contains("List (API version v1)") && why.contains("`token` is a map"),
        "{why}"
    );
}

/// v1's List, public before a migration made it require authentication.
struct PublicV1;
impl Operation for PublicV1 {
    const INFO: &'static OperationInfo = &LIST_V1;
    const PAGINATION: Option<Pagination> = pagination(false);
    const AUTH_SCHEMES: Option<&'static [AuthScheme]> = Some(&[]);
    type Input = Loose;
    type Output = Value;
}

/// v1's List, authenticated before a migration made it public.
struct BearerV1;
impl Operation for BearerV1 {
    const INFO: &'static OperationInfo = &LIST_V1;
    const PAGINATION: Option<Pagination> = pagination(false);
    const AUTH_SCHEMES: Option<&'static [AuthScheme]> = Some(&[AuthScheme::Bearer]);
    type Input = Loose;
    type Output = Value;
}

/// `Current` at v2, with `Old` serving v1 through it, under `tokens`.
fn versioned<Current, Old>(tokens: PageTokens) -> Result<Crucible, BuildError>
where
    Current: Operation<Input = Loose, Output = Value>,
    Old: Operation<Output = Value>,
{
    let ok = |_: Arc<()>, _| std::future::ready(Ok(json!({})));
    let operations = Operations::builder(&SERVICE)
        .add::<Current, _, _>(Arc::new(()), ok)
        .versions(ApiVersion::new(2, "v2"), &OLDER)
        .add_versioned::<Old, Current>(V1, &[], None)
        .build()
        .unwrap();
    Crucible::builder(operations)
        .protocol(InvokeProtocol)
        .interceptor(tokens)
        .build()
}

// The caller binding reads authentication from the entry a request's
// API version serves, as `job.metadata()` gives it, not from the current
// entry: a migration that changes an operation's authentication is
// judged by the version the request names. The
// AuthenticatorChain plans per served entry the same way.
#[test]
fn anonymous_callers_are_judged_by_each_api_versions_authentication() {
    // v1 was public, v2 requires authentication: only v1's anonymous
    // callers need the choice.
    let Err(BuildError::Prepare(why)) =
        versioned::<Authenticated, PublicV1>(PageTokens::new(keys(), |_| None))
    else {
        panic!("built");
    };
    assert!(
        why.contains("anonymous callers reach List (API version v1) ("),
        "{why}"
    );
    assert!(
        versioned::<Authenticated, PublicV1>(PageTokens::new(keys(), |_| None).allow_anonymous())
            .is_ok()
    );
    // v1 required authentication, v2 is public: only v2's.
    let Err(BuildError::Prepare(why)) =
        versioned::<StringToken, BearerV1>(PageTokens::new(keys(), |_| None))
    else {
        panic!("built");
    };
    assert!(why.contains("anonymous callers reach List ("), "{why}");
    assert!(!why.contains("API version v1"), "{why}");
}

#[test]
fn a_map_token_and_anonymous_callers_are_both_reported() {
    let Err(BuildError::Prepare(why)) = service::<MapToken>(PageTokens::new(keys(), |_| None)).0
    else {
        panic!("built");
    };
    assert!(why.contains("`token` is a map"), "{why}");
    assert!(why.contains("anonymous callers reach List ("), "{why}");
}

#[test]
fn sharing_one_anonymous_binding_is_an_explicit_choice() {
    // The listing admits anonymous callers, whom the binding cannot tell
    // apart: the service must choose to let them share one binding.
    let why = refusal(PageTokens::new(keys(), |_| None));
    assert!(why.contains("anonymous callers reach List ("), "{why}");
    assert!(why.contains("PageTokens::allow_anonymous"), "{why}");
    assert!(
        service::<StringToken>(PageTokens::new(keys(), |_| None).allow_anonymous())
            .0
            .is_ok()
    );
    // An operation that requires authentication has no anonymous callers.
    assert!(
        service::<Authenticated>(PageTokens::new(keys(), |_| None))
            .0
            .is_ok()
    );
}

#[tokio::test]
async fn a_binding_that_names_no_one_is_refused_on_an_authenticated_operation() {
    // Anonymous callers allowed, a nameless request to a listing that
    // admits them shares the anonymous binding.
    let (open, ran) = service::<StringToken>(tokens());
    let answer = open.unwrap().invoke("List", json!({})).await;
    assert!(answer["output"].is_object(), "{answer}");
    assert!(ran.load(Ordering::Relaxed));
    // A listing that requires authentication has no anonymous callers,
    // so a binding that names no one missed an authenticated caller:
    // the service's internal error, never the anonymous binding.
    let (closed, ran) = service::<Authenticated>(PageTokens::new(keys(), |_| None));
    let answer = closed.unwrap().invoke("List", json!({})).await;
    assert_eq!(answer["error"]["__type"], "InternalFailure", "{answer}");
    assert!(!ran.load(Ordering::Relaxed));
}

#[tokio::test]
async fn an_authenticated_caller_the_binding_misses_is_refused() {
    // With anonymous callers allowed, a request to an operation that
    // requires authentication still never falls into the shared binding:
    // its caller was authenticated, and the binding did not recognise
    // them.
    let (built, ran) =
        service::<Authenticated>(PageTokens::new(keys(), header_caller).allow_anonymous());
    let built = built.unwrap();
    let answer = built.invoke("List", json!({})).await;
    assert_eq!(answer["error"]["__type"], "InternalFailure", "{answer}");
    assert!(!ran.load(Ordering::Relaxed));
}

#[tokio::test]
async fn a_token_that_is_not_a_string_is_not_read_as_absent() {
    let (service, ran) = service::<StringToken>(tokens());
    let service = service.unwrap();
    let answer = service.invoke("List", json!({ "token": {"k": "v"} })).await;
    assert!(answer["error"].is_object(), "{answer}");
    assert!(!ran.load(Ordering::Relaxed));
    // A string and an absent token both reach the operation.
    for input in [json!({}), json!({ "token": null }), json!({ "token": "" })] {
        let answer = service.invoke("List", input).await;
        assert!(answer["output"].is_object(), "{answer}");
    }
}

#[tokio::test]
async fn an_input_that_is_not_an_object_is_an_internal_error() {
    let (service, ran) = service::<BareInput>(tokens());
    let answer = service.unwrap().invoke("List", json!("x")).await;
    assert!(answer["error"].is_object(), "{answer}");
    assert!(!ran.load(Ordering::Relaxed));
}

#[test]
fn every_part_of_the_request_binds() {
    let base = binding("s#S", "s#List", Some("alice"), &json!({"tag": "a"}));
    assert_eq!(
        base,
        binding("s#S", "s#List", Some("alice"), &json!({"tag": "a"}))
    );
    for other in [
        binding("s#T", "s#List", Some("alice"), &json!({"tag": "a"})),
        binding("s#S", "s#Other", Some("alice"), &json!({"tag": "a"})),
        binding("s#S", "s#List", Some("bob"), &json!({"tag": "a"})),
        binding("s#S", "s#List", None, &json!({"tag": "a"})),
        binding("s#S", "s#List", Some(""), &json!({"tag": "a"})),
        binding("s#S", "s#List", Some("alice"), &json!({"tag": "b"})),
        binding("s#S", "s#List", Some("alice"), &json!({})),
    ] {
        assert_ne!(base, other);
    }
}

#[test]
fn parts_cannot_trade_bytes() {
    assert_ne!(
        binding("ab", "c", None, &json!({})),
        binding("a", "bc", None, &json!({}))
    );
}

#[test]
fn nested_member_order_does_not_matter() {
    let one: serde_json::Value =
        serde_json::from_str(r#"{"f":{"x":[{"b":1,"a":2}],"y":"q"},"e":null}"#).unwrap();
    let two: serde_json::Value =
        serde_json::from_str(r#"{"e":null,"f":{"y":"q","x":[{"a":2,"b":1}]}}"#).unwrap();
    assert_eq!(binding("s", "o", None, &one), binding("s", "o", None, &two));
    // Arrays keep their order: a list filter in another order is another listing.
    assert_ne!(
        binding("s", "o", None, &json!({"t": ["a", "b"]})),
        binding("s", "o", None, &json!({"t": ["b", "a"]}))
    );
}

#[test]
fn member_order_does_not_matter() {
    let one: serde_json::Value = serde_json::from_str(r#"{"a":1,"b":2}"#).unwrap();
    let two: serde_json::Value = serde_json::from_str(r#"{"b":2,"a":1}"#).unwrap();
    assert_eq!(binding("s", "o", None, &one), binding("s", "o", None, &two));
}
