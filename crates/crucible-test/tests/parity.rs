//! The parity matrix against the fixture router: a right table passes, and
//! a wrong cell, a forgotten operation or a stale name fails, readably.

mod common;

use common::{request, router, service};
use crucible_ir::ir::Segment;
use crucible_test::Observation;
use crucible_test::parity::{Expect, Parity, Probe, Verdict};
use tower::ServiceExt;

/// A caller: a bearer token (none for anonymous) and a fault to inject.
#[derive(Clone)]
struct Caller {
    token: Option<&'static str>,
    fault: Option<&'static str>,
}

const ADMIN: Caller = Caller {
    token: Some("admin"),
    fault: None,
};
const READER: Caller = Caller {
    token: Some("reader"),
    fault: None,
};
const ANONYMOUS: Caller = Caller {
    token: None,
    fault: None,
};

/// The request for a cell: the operation's method and route, labels filled.
async fn probe(probe: Probe<Caller>) -> Observation {
    let operation = probe.operation.ir();
    let path: String = operation
        .uri
        .segments
        .iter()
        .map(|segment| match segment {
            Segment::Literal(literal) => format!("/{literal}"),
            Segment::Label(_) => "/b-0001".to_owned(),
        })
        .collect();
    let caller = probe.caller;
    let response = router()
        .oneshot(request(
            &operation.method,
            &path,
            caller.token,
            caller.fault,
        ))
        .await
        .unwrap();
    Observation::from_response(response).await
}

/// The library's policy: anyone may check health; readers read; admins
/// do anything; nobody else is let in.
fn policy(service: &crucible_ir::ir::Service) -> Parity<Caller> {
    Parity::new(service)
        .actor("admin", ADMIN)
        .actor("reader", READER)
        .actor("anonymous", ANONYMOUS)
        .expect_all("Health", Expect::Allow)
        .expect_unauthenticated("anonymous")
        .expect_where(|_| true, "admin", Expect::Allow)
        .expect_where(|op| op.ir().readonly, "reader", Expect::Allow)
        .row("CreateBook", [("reader", Expect::Deny)])
        .row("UpdateBook", [("reader", Expect::Deny)])
        .row("DeleteBook", [("reader", Expect::Deny)])
}

#[tokio::test]
async fn the_policy_holds_for_every_operation_and_actor() {
    let parity = policy(&service());
    assert!(parity.coverage().is_complete(), "{:?}", parity.coverage());
    let report = parity.run(probe).await;
    report.assert_ok();
    assert_eq!(report.cells.len(), 6 * 3);
    assert_eq!(parity.operations().len(), 6);
    assert!(!parity.operations()[0].ir().id.name().is_empty());
}

#[tokio::test]
async fn a_wrong_cell_is_a_mismatch_shown_in_the_matrix() {
    let reader_deletes = Caller {
        token: Some("reader"),
        fault: Some("reader-deletes"),
    };
    let report = policy(&service())
        .actor("buggy-reader", reader_deletes)
        .expect_where(|op| op.ir().readonly, "buggy-reader", Expect::Allow)
        .row("CreateBook", [("buggy-reader", Expect::Deny)])
        .row("UpdateBook", [("buggy-reader", Expect::Deny)])
        .row("DeleteBook", [("buggy-reader", Expect::Deny)])
        .run(probe)
        .await;
    assert!(!report.is_ok());
    let mismatches: Vec<_> = report.mismatches().collect();
    assert_eq!(mismatches.len(), 1, "{report}");
    assert_eq!(mismatches[0].operation, "DeleteBook");
    assert_eq!(mismatches[0].actor, "buggy-reader");
    assert_eq!(mismatches[0].verdict, Verdict::Allow);
    let text = report.to_string();
    assert!(text.contains("1 mismatched"), "{text}");
    assert!(text.contains("Deny -> Allow (204)"), "{text}");
    assert!(
        text.contains("DeleteBook as buggy-reader: expected Deny, observed Allow (204)"),
        "{text}"
    );
    // The matrix has a row per operation and a column per actor.
    assert!(text.contains("| buggy-reader"), "{text}");
    assert!(
        text.lines()
            .any(|line| line.trim_start().starts_with("Health ")),
        "{text}"
    );
}

#[tokio::test]
#[should_panic(expected = "DeleteBook as reader: expected Allow, observed Deny")]
async fn assert_ok_panics_with_the_report() {
    policy(&service())
        .expect("DeleteBook", "reader", Expect::Allow)
        .run(probe)
        .await
        .assert_ok();
}

#[tokio::test]
async fn an_operation_the_matrix_forgets_fails_the_run() {
    let mut service = service();
    let mut added = service.operations[0].clone();
    added.id = crucible_ir::ShapeId::new(added.id.namespace(), "ArchiveBook");
    service.operations.push(added);
    let report = policy(&service).run(probe).await;
    assert!(!report.is_ok());
    assert!(report.mismatches().next().is_none());
    // Admin's and anonymous' cells come from rules over the model (every
    // operation; every one that requires authentication); the reader's
    // are written per operation, so the new one has none.
    assert_eq!(
        report.coverage.uncovered,
        vec![("ArchiveBook".to_owned(), "reader".to_owned())],
    );
    let text = report.to_string();
    assert!(text.contains("ArchiveBook as reader"), "{text}");
    // An exemption with a reason closes the gap.
    let report = policy(&service)
        .exempt("ArchiveBook", "not reachable over HTTP in this suite")
        .run(probe)
        .await;
    assert!(report.coverage.uncovered.is_empty(), "{report}");
    // Admin's and anonymous' rules still name it: say which to drop.
    assert!(report.coverage.exempt_but_expected.contains("ArchiveBook"));
    assert!(
        report
            .cells
            .iter()
            .all(|cell| cell.operation != "ArchiveBook")
    );
}

#[tokio::test]
async fn stale_names_and_bare_exemptions_are_reported() {
    let parity = policy(&service())
        .expect("RemovedOperation", "admin", Expect::Allow)
        .expect("Health", "ghost", Expect::Allow)
        .exempt("DeleteBook", " ");
    let coverage = parity.coverage();
    assert!(coverage.unknown_operations.contains("RemovedOperation"));
    assert!(coverage.unknown_actors.contains("ghost"));
    assert!(coverage.unreasoned.contains("DeleteBook"));
    assert!(coverage.exempt_but_expected.contains("DeleteBook"));
    let report = parity.run(probe).await;
    assert!(!report.is_ok());
    let text = report.to_string();
    assert!(
        text.contains("operations the model does not declare: RemovedOperation"),
        "{text}"
    );
    assert!(text.contains("actors never added: ghost"), "{text}");
    // An exempt operation is not probed.
    assert!(
        report
            .cells
            .iter()
            .all(|cell| cell.operation != "DeleteBook")
    );

    let empty = Parity::<Caller>::new(&service()).coverage();
    assert!(empty.no_actors);
    assert!(!empty.is_complete());
}

#[tokio::test]
async fn custom_expectations_and_classifiers() {
    let report = Parity::new(&service())
        .actor("reader", READER)
        .expect_all("Health", Expect::satisfies("200 ok", |o| o.status == 200))
        .expect_where(|op| op.name() != "Health", "reader", Expect::Allow)
        // A classifier that reads 403 as Allow makes the reader's refusals pass.
        .classify(|observation| match Verdict::classify(observation) {
            Verdict::Deny => Verdict::Allow,
            other => other,
        })
        .run(probe)
        .await;
    report.assert_ok();
    let denied =
        Observation::new(axum::http::StatusCode::NOT_FOUND).with_error("NotFoundException");
    assert!(Expect::hidden().holds(&denied, Verdict::classify(&denied)));
    assert_eq!(
        Verdict::classify(&Observation::new(axum::http::StatusCode::BAD_GATEWAY)),
        Verdict::Failed
    );
    assert!(!Expect::Allow.holds(
        &Observation::new(axum::http::StatusCode::INTERNAL_SERVER_ERROR),
        Verdict::Failed
    ));
}
