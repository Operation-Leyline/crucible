use std::collections::BTreeSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context as TaskContext, Poll};

use axum::http::{HeaderValue, Request};

use super::{Session, Settings};
use crate::Context;
use crate::permissions::{
    AuthorizationRequest, Authorizer, Check, Listing, Mode, Obligation, ObligationOutcome,
    ObligationRecord, OperationFacts, PermissionInfo, RequirementInfo, Requirements, ResourceInfo,
    ResourceRef, Tier, Verdict, Visibility,
};

static WORKSPACE: ResourceInfo = ResourceInfo {
    name: "workspace",
    identifiers: &["workspaceId"],
    not_found: "No such workspace.",
};
static INBOX: ResourceInfo = ResourceInfo {
    name: "inbox",
    identifiers: &["workspaceId", "inboxId"],
    not_found: "No such inbox.",
};
static ADMIN: PermissionInfo = PermissionInfo {
    resource: &WORKSPACE,
    symbol: "admin",
    value: "workspace:admin",
    aliases: &[],
    tier: Tier::NotGrantable,
    denied: "This principal does not hold workspace:admin on that workspace.",
};
static READ: PermissionInfo = PermissionInfo {
    resource: &INBOX,
    symbol: "read",
    value: "inbox:read",
    aliases: &[],
    tier: Tier::Public,
    denied: "This principal does not hold inbox:read on that inbox.",
};
static REQUIREMENTS: Requirements = Requirements::None;
static FILTERS: Requirements = Requirements::List(&[RequirementInfo {
    mode: Mode::Filter,
    permission: &READ,
    conditional: false,
}]);
const OBLIGATION: Obligation = Obligation {
    operation: "t#Op",
    index: 0,
    permission: &ADMIN,
};

/// Answers every check alike, after yielding once, so a test can hold a
/// call in flight.
struct Answering(Verdict);
#[async_trait::async_trait]
impl Authorizer for Answering {
    async fn decide(
        &self,
        _: &AuthorizationRequest<'_>,
        checks: &[Check],
    ) -> crate::Result<Vec<Verdict>> {
        YieldOnce(false).await;
        Ok(vec![self.0; checks.len()])
    }
}

/// Cannot tell.
struct Failing;
#[async_trait::async_trait]
impl Authorizer for Failing {
    async fn decide(
        &self,
        _: &AuthorizationRequest<'_>,
        _: &[Check],
    ) -> crate::Result<Vec<Verdict>> {
        Err(crate::Error::internal("the grants table is unreachable"))
    }
}

struct YieldOnce(bool);
impl Future for YieldOnce {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<()> {
        if self.0 {
            return Poll::Ready(());
        }
        self.0 = true;
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

fn settings(authorizer: impl Authorizer, shadow: bool) -> Arc<Settings> {
    Arc::new(Settings {
        authorizer: Arc::new(authorizer),
        refusal: Arc::new(|refusal| refusal.default_error()),
        not_found: None,
        registry: Arc::new(vec![&ADMIN, &READ]),
        shadow,
        assert_obligations: true,
    })
}

fn facts(requirements: &'static Requirements) -> OperationFacts {
    OperationFacts {
        id: "t#Op",
        readonly: false,
        idempotent: false,
        requirements,
        assigns: None,
    }
}

fn session(verdict: Verdict, shadow: bool) -> Session {
    Session::new(settings(Answering(verdict), shadow), facts(&REQUIREMENTS))
}

fn context() -> Arc<Context> {
    let (parts, ()) = Request::new(()).into_parts();
    Arc::new(Context::new(HeaderValue::from_static("r-1"), None, parts))
}

fn with_obligation(session: &Session, context: &Context) {
    context.set_attribute(session.clone());
    session.update(context, |record| {
        record.obligations.push(ObligationRecord {
            obligation: OBLIGATION,
            outcome: ObligationOutcome::Open,
        });
    });
}

fn outcome(context: &Context) -> ObligationOutcome {
    context
        .attribute::<crate::permissions::AuthorizationRecord>()
        .unwrap()
        .obligations[0]
        .outcome
        .clone()
}

fn listing(session: &Session, visibility: Visibility) {
    session.edit(|record| {
        record.listing = Some((
            Listing {
                permission: &READ,
                resource: ResourceRef::all(&INBOX, ["w-1"]),
            },
            visibility,
        ));
    });
}

fn only(ids: &[&str]) -> Visibility {
    Visibility::Only(ids.iter().map(|id| (*id).to_owned()).collect())
}

#[tokio::test]
async fn hiding_a_resource_the_request_binds_nothing_of_is_denied() {
    let session = session(Verdict::Hidden, false);
    let context = context();
    let bound = Check::handler(&ADMIN, ResourceRef::new(&WORKSPACE, ["w-1"]));
    let unbound = Check::handler(&ADMIN, ResourceRef::all(&WORKSPACE, Vec::<String>::new()));
    let verdicts = session
        .decide_for_handler(&context, &[bound, unbound])
        .await
        .unwrap();
    assert_eq!(verdicts, [Verdict::Hidden, Verdict::Denied]);
    let record = context
        .attribute::<crate::permissions::AuthorizationRecord>()
        .unwrap();
    assert_eq!(record.decisions.len(), 2);
}

#[tokio::test]
async fn the_record_names_the_binding_that_allowed_a_check() {
    use crate::roles::RoleBinding;
    /// Allows the workspace check, names a binding for each, and
    /// refuses the inbox one.
    struct Naming;
    #[async_trait::async_trait]
    impl Authorizer for Naming {
        async fn decide(
            &self,
            _: &AuthorizationRequest<'_>,
            checks: &[Check],
        ) -> crate::Result<Vec<Verdict>> {
            Ok(checks
                .iter()
                .map(|check| match check.permission.value {
                    "workspace:admin" => Verdict::Allowed,
                    _ => Verdict::Denied,
                })
                .collect())
        }

        async fn decide_naming_bindings(
            &self,
            request: &AuthorizationRequest<'_>,
            checks: &[Check],
            allowed_by: &mut Vec<Option<RoleBinding>>,
        ) -> crate::Result<Vec<Verdict>> {
            allowed_by.extend(
                checks
                    .iter()
                    .map(|_| Some(RoleBinding::new("admin", "workspace", ["w-1"]))),
            );
            self.decide(request, checks).await
        }
    }
    let named = Session::new(settings(Naming, false), facts(&REQUIREMENTS));
    let request = context();
    let checks = [
        Check::handler(&ADMIN, ResourceRef::new(&WORKSPACE, ["w-1"])),
        Check::handler(&READ, ResourceRef::new(&INBOX, ["w-1", "i-1"])),
    ];
    named.decide_for_handler(&request, &checks).await.unwrap();
    let record = request
        .attribute::<crate::permissions::AuthorizationRecord>()
        .unwrap();
    // Only beside an allowed check.
    assert_eq!(
        record.decisions[0].allowed_by,
        Some(RoleBinding::new("admin", "workspace", ["w-1"]))
    );
    assert_eq!(record.decisions[1].allowed_by, None);
    // An Authorizer that names nothing leaves it empty.
    let unnamed = session(Verdict::Allowed, false);
    let request = context();
    unnamed.decide_for_handler(&request, &checks).await.unwrap();
    let record = request
        .attribute::<crate::permissions::AuthorizationRecord>()
        .unwrap();
    assert!(record.decisions.iter().all(|d| d.allowed_by.is_none()));
}

#[tokio::test]
async fn a_check_that_does_not_name_one_instance_is_a_wiring_error() {
    let session = session(Verdict::Allowed, false);
    let incomplete = Check::handler(&ADMIN, ResourceRef::new(&WORKSPACE, ["a", "b"]));
    assert!(session.decide(&context(), &[incomplete]).await.is_err());
}

#[tokio::test]
async fn an_obligation_is_closed_once() {
    let session = session(Verdict::Denied, false);
    let context = context();
    with_obligation(&session, &context);
    let workspace = ResourceRef::new(&WORKSPACE, ["w-1"]);
    assert!(
        session
            .discharge(&context, OBLIGATION, workspace.clone())
            .await
            .is_err()
    );
    // Neither a second discharge nor not_applicable rewrites the refusal.
    assert!(
        session
            .discharge(&context, OBLIGATION, workspace)
            .await
            .is_err()
    );
    assert!(
        session
            .not_applicable(&context, OBLIGATION, "never mind".to_owned())
            .is_err()
    );
    assert_eq!(
        outcome(&context),
        ObligationOutcome::Discharged(Verdict::Denied)
    );
    assert!(session.unsatisfied().is_some());
}

#[tokio::test]
async fn a_discharge_in_flight_holds_its_obligation() {
    let session = session(Verdict::Denied, false);
    let context = context();
    with_obligation(&session, &context);
    let workspace = ResourceRef::new(&WORKSPACE, ["w-1"]);
    let mut discharge = Box::pin(session.discharge(&context, OBLIGATION, workspace.clone()));
    assert!(futures_util::poll!(&mut discharge).is_pending());
    // While the Authorizer is asked, nothing else closes it: a
    // not_applicable cannot slip past the refusal on its way...
    assert!(
        session
            .not_applicable(&context, OBLIGATION, "never mind".to_owned())
            .is_err()
    );
    // ...nor a second discharge race it...
    assert!(
        session
            .discharge(&context, OBLIGATION, workspace.clone())
            .await
            .is_err()
    );
    // ...and it is still unsatisfied, so commit would refuse.
    assert!(session.unsatisfied().is_some());
    assert!(discharge.await.is_err());
    assert_eq!(
        outcome(&context),
        ObligationOutcome::Discharged(Verdict::Denied)
    );

    // A discharge dropped mid-call gives the obligation back.
    let session = self::session(Verdict::Allowed, false);
    let context = self::context();
    with_obligation(&session, &context);
    {
        let mut discharge = Box::pin(session.discharge(&context, OBLIGATION, workspace));
        assert!(futures_util::poll!(&mut discharge).is_pending());
    }
    session
        .not_applicable(&context, OBLIGATION, "not this case".to_owned())
        .unwrap();
    assert_eq!(
        outcome(&context),
        ObligationOutcome::NotApplicable("not this case".to_owned())
    );
}

#[test]
fn a_listing_that_shows_less_than_everything_must_be_read() {
    for (visibility, read, unsatisfied) in [
        (Visibility::All, false, false),
        (only(&["i-1"]), false, true),
        (only(&["i-1"]), true, false),
    ] {
        let session = session(Verdict::Allowed, false);
        listing(&session, visibility.clone());
        if read {
            assert_eq!(session.visibility().unwrap(), visibility);
        }
        assert_eq!(
            session.unsatisfied().is_some(),
            unsatisfied,
            "{visibility:?}, read {read}"
        );
    }
}

#[test]
fn shadow_shows_nothing_of_a_listing_it_could_not_answer() {
    let outage = || crate::Error::internal("the grants table is unreachable");
    let reading = OperationFacts {
        readonly: true,
        ..facts(&FILTERS)
    };
    let shadow = Session::new(settings(Failing, true), reading);
    shadow.listing_unanswered(outage()).unwrap();
    assert_eq!(
        shadow.visibility().unwrap(),
        Visibility::Only(BTreeSet::new())
    );
    // An operation that changes state fails instead: on an empty
    // listing it would be a no-op success.
    let writing = Session::new(settings(Failing, true), facts(&FILTERS));
    assert!(writing.listing_unanswered(outage()).is_err());
    // Enforcing, there is no listing to read: the request was refused.
    let enforcing = Session::new(settings(Failing, false), reading);
    enforcing.listing_unanswered(outage()).unwrap();
    assert!(enforcing.visibility().is_err());
}

#[cfg(feature = "idempotency")]
#[tokio::test]
async fn a_success_served_on_an_unanswered_listing_is_never_replayed() {
    let reading = OperationFacts {
        readonly: true,
        ..facts(&FILTERS)
    };
    let first = Session::new(settings(Failing, true), reading);
    first
        .listing_unanswered(crate::Error::internal("down"))
        .unwrap();
    let stored = first.stored();
    assert_eq!(stored["listing"], "unanswered");
    for (shadow, now) in [(true, Visibility::All), (false, Visibility::All)] {
        let session = Session::new(settings(Answering(Verdict::Allowed), shadow), reading);
        let context = context();
        context.set_attribute(session.clone());
        listing(&session, now);
        assert!(
            !super::reauthorize(&context, &stored).await.unwrap(),
            "shadow {shadow}"
        );
    }
}

#[test]
fn identifiers_are_escaped_and_cut_short_for_logs() {
    let long = "x".repeat(100);
    let resource = ResourceRef::new(&INBOX, ["w\n1\u{202e}", long.as_str()]);
    let logged = crate::permissions::loggable(&resource);
    assert!(logged.starts_with("inbox(w\\n1\\u{202e}, xxx"), "{logged}");
    assert!(logged.ends_with("...)"), "{logged}");
    assert!(logged.len() < 100, "{logged}");
    let many = ResourceRef::new(&INBOX, vec!["a"; 20]);
    assert_eq!(
        crate::permissions::loggable(&many),
        "inbox(a, a, a, a, a, a, a, a, ...)"
    );
}

#[cfg(feature = "idempotency")]
#[tokio::test]
async fn allowed_handler_checks_are_stored_once_and_read_back() {
    let session = session(Verdict::Allowed, false);
    let context = context();
    with_obligation(&session, &context);
    session
        .discharge(&context, OBLIGATION, ResourceRef::new(&WORKSPACE, ["w-1"]))
        .await
        .unwrap();
    // The same permission on the same resource again: kept once.
    let again = Check::handler(&ADMIN, ResourceRef::new(&WORKSPACE, ["w-1"]));
    session
        .decide_for_handler(&context, &[again.clone(), again])
        .await
        .unwrap();
    let stored = session.stored();
    assert_eq!(
        stored,
        serde_json::json!({
            "checks": [{
                "resource": "workspace",
                "permission": "workspace:admin",
                "identifiers": ["w-1"],
                "obligation": 0,
            }],
            "listing": null,
        })
    );
    let (read, _) = session.read_stored(&stored).unwrap();
    assert_eq!(
        read,
        [Check::obligation(
            &OBLIGATION,
            ResourceRef::new(&WORKSPACE, ["w-1"])
        )]
    );
    // A record from before listings were kept is a bare array.
    let legacy = stored["checks"].clone();
    assert_eq!(session.read_stored(&legacy).unwrap().0, read);
    // One kept without an authorization: no checks, a listing unknown.
    let (none, listing) = session.read_stored(&serde_json::Value::Null).unwrap();
    assert!(none.is_empty());
    assert_eq!(listing, super::Shown::All);
    // A permission the registry no longer has cannot be asked again.
    let dropped = serde_json::json!([{
        "resource": "workspace", "permission": "workspace:gone",
        "identifiers": ["w-1"], "obligation": null,
    }]);
    assert!(session.read_stored(&dropped).is_none());
}

#[cfg(feature = "idempotency")]
#[tokio::test]
async fn a_replay_must_show_no_more_of_a_listing_than_the_caller_sees_now() {
    let stored = |visibility: Option<Visibility>| {
        let session = session(Verdict::Allowed, false);
        if let Some(visibility) = visibility {
            listing(&session, visibility);
        }
        session.stored()
    };
    let cases = [
        // (stored, now, replayed)
        (Some(Visibility::All), Some(Visibility::All), true),
        (Some(Visibility::All), Some(only(&["i-1"])), false),
        (Some(only(&["i-1", "i-2"])), Some(only(&["i-1"])), false),
        (
            Some(only(&["i-1", "i-2"])),
            Some(only(&["i-2", "i-1"])),
            true,
        ),
        // Only a digest is kept: a set that grew is refused as well.
        (Some(only(&["i-1"])), Some(only(&["i-1", "i-2"])), false),
        (Some(only(&["i-1"])), Some(Visibility::All), true),
        (Some(only(&[])), Some(only(&["i-1"])), true),
        // A record that does not say what its listing showed.
        (None, Some(only(&["i-1"])), false),
        (None, Some(Visibility::All), true),
        // No listing now: what the caller may see is unknown.
        (Some(only(&["i-1"])), None, false),
        (Some(Visibility::All), None, true),
    ];
    for (then, now, replayed) in cases {
        let record = stored(then.clone());
        for shadow in [false, true] {
            let session = session(Verdict::Allowed, shadow);
            let context = context();
            context.set_attribute(session.clone());
            if let Some(now) = now.clone() {
                listing(&session, now);
            }
            let answer = super::reauthorize(&context, &record).await.unwrap();
            // Shadow mode logs what it would refuse, and refuses nothing.
            assert_eq!(
                answer,
                replayed || shadow,
                "{then:?} then, {now:?} now, shadow {shadow}"
            );
        }
    }
}

#[cfg(feature = "idempotency")]
#[tokio::test]
async fn shadow_replays_what_it_cannot_reauthorize() {
    let record = serde_json::json!({
        "checks": [{
            "resource": "workspace", "permission": "workspace:admin",
            "identifiers": ["w-1"], "obligation": null,
        }],
        "listing": null,
    });
    let gone = serde_json::json!([{
        "resource": "workspace", "permission": "workspace:gone",
        "identifiers": ["w-1"], "obligation": null,
    }]);
    for shadow in [false, true] {
        let context = context();
        // The Authorizer cannot tell.
        context.set_attribute(Session::new(
            settings(Failing, shadow),
            facts(&REQUIREMENTS),
        ));
        let answer = super::reauthorize(&context, &record).await;
        assert_eq!(answer.is_ok(), shadow, "shadow {shadow}");
        // It says Denied.
        context.set_attribute(session(Verdict::Denied, shadow));
        let answer = super::reauthorize(&context, &record).await;
        assert_eq!(answer.is_ok(), shadow, "shadow {shadow}");
        // A permission the model dropped.
        assert_eq!(
            super::reauthorize(&context, &gone).await.unwrap(),
            shadow,
            "shadow {shadow}"
        );
    }
}

#[cfg(feature = "idempotency")]
#[tokio::test]
async fn commit_with_an_obligation_open_is_refused_in_every_build_but_shadow() {
    for (shadow, refused) in [(false, true), (true, false)] {
        let session = session(Verdict::Allowed, shadow);
        let context = context();
        with_obligation(&session, &context);
        let commit = context
            .clone()
            .scope(async { super::before_commit() })
            .await;
        assert_eq!(commit.is_err(), refused, "shadow {shadow}");
    }
}
