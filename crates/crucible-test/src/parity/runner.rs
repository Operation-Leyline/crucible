use super::{Coverage, Expect, OperationRef, ParityReport, Probe, ProbedCell, Verdict};
use crate::Observation;
use crucible_ir::ir::Service;
use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;

type Classify = Arc<dyn Fn(&Observation) -> Verdict + Send + Sync>;

/// An authorization matrix over a service's operations: which actor may do
/// what. [`run`](Self::run) asks every operation as every actor and compares
/// each answer with the expectation; an operation of the model that the
/// matrix neither covers nor exempts (with a reason) fails the run, so a new
/// operation cannot ship without a decision about who may call it.
///
/// `A` is whatever the probe needs to act as an actor: a bearer token, a
/// `Principal`, a client.
pub struct Parity<A> {
    operations: Vec<OperationRef>,
    actors: Vec<(String, A)>,
    expectations: BTreeMap<(String, String), Expect>,
    exempt: BTreeMap<String, String>,
    classify: Classify,
}

impl<A> Parity<A> {
    /// A matrix over every operation `service` declares, internal ones
    /// included, with no actors and no expectations yet.
    pub fn new(service: &Service) -> Self {
        let mut operations: Vec<OperationRef> = service
            .operations
            .iter()
            .cloned()
            .map(OperationRef::new)
            .collect();
        operations.sort_by(|a, b| a.name().cmp(b.name()));
        Self {
            operations,
            actors: Vec::new(),
            expectations: BTreeMap::new(),
            exempt: BTreeMap::new(),
            classify: Arc::new(Verdict::classify),
        }
    }

    /// Adds a column: an actor the probe will act as, named for the matrix.
    pub fn actor(mut self, name: impl Into<String>, caller: A) -> Self {
        self.actors.push((name.into(), caller));
        self
    }

    /// The answer `actor` must get from `operation`.
    pub fn expect(mut self, operation: &str, actor: &str, expect: Expect) -> Self {
        self.expectations
            .insert((operation.to_owned(), actor.to_owned()), expect);
        self
    }

    /// One row: what each named actor must get from `operation`.
    pub fn row<'a>(
        mut self,
        operation: &str,
        cells: impl IntoIterator<Item = (&'a str, Expect)>,
    ) -> Self {
        for (actor, expect) in cells {
            self = self.expect(operation, actor, expect);
        }
        self
    }

    /// The same answer for every actor added so far.
    pub fn expect_all(mut self, operation: &str, expect: Expect) -> Self {
        let actors: Vec<String> = self.actors.iter().map(|(name, _)| name.clone()).collect();
        for actor in actors {
            self = self.expect(operation, &actor, expect.clone());
        }
        self
    }

    /// `expect` for `actor` on every operation `select` picks, as the model
    /// describes it (`|op| op.ir().readonly`, say).
    pub fn expect_where(
        mut self,
        select: impl Fn(&OperationRef) -> bool,
        actor: &str,
        expect: Expect,
    ) -> Self {
        let names: Vec<String> = self
            .operations
            .iter()
            .filter(|operation| select(operation))
            .map(|operation| operation.name().to_owned())
            .collect();
        for name in names {
            self = self.expect(&name, actor, expect.clone());
        }
        self
    }

    /// `Unauthenticated` for `actor` on every operation that requires
    /// authentication: what a caller without a valid credential gets.
    pub fn expect_unauthenticated(self, actor: &str) -> Self {
        self.expect_where(
            OperationRef::requires_authentication,
            actor,
            Expect::Unauthenticated,
        )
    }

    /// Leaves `operation` out of the run, for `reason` (which must not be
    /// empty): one the probe cannot reach, say a sender-signed webhook.
    pub fn exempt(mut self, operation: &str, reason: impl Into<String>) -> Self {
        self.exempt.insert(operation.to_owned(), reason.into());
        self
    }

    /// Replaces how an answer is read as a [`Verdict`].
    pub fn classify(
        mut self,
        classify: impl Fn(&Observation) -> Verdict + Send + Sync + 'static,
    ) -> Self {
        self.classify = Arc::new(classify);
        self
    }

    pub fn operations(&self) -> &[OperationRef] {
        &self.operations
    }

    /// What the matrix leaves out or gets wrong about the model, without
    /// probing anything.
    pub fn coverage(&self) -> Coverage {
        let known_operation = |name: &str| self.operations.iter().any(|op| op.name() == name);
        let known_actor = |name: &str| self.actors.iter().any(|(actor, _)| actor == name);
        let mut coverage = Coverage::default();
        for operation in &self.operations {
            if self.exempt.contains_key(operation.name()) {
                continue;
            }
            for (actor, _) in &self.actors {
                if !self
                    .expectations
                    .contains_key(&(operation.name().to_owned(), actor.clone()))
                {
                    coverage
                        .uncovered
                        .push((operation.name().to_owned(), actor.clone()));
                }
            }
        }
        for (operation, actor) in self.expectations.keys() {
            if !known_operation(operation) {
                coverage.unknown_operations.insert(operation.clone());
            }
            if !known_actor(actor) {
                coverage.unknown_actors.insert(actor.clone());
            }
            if self.exempt.contains_key(operation) {
                coverage.exempt_but_expected.insert(operation.clone());
            }
        }
        for (operation, reason) in &self.exempt {
            if !known_operation(operation) {
                coverage.unknown_operations.insert(operation.clone());
            }
            if reason.trim().is_empty() {
                coverage.unreasoned.insert(operation.clone());
            }
        }
        if self.actors.is_empty() {
            coverage.no_actors = true;
        }
        coverage
    }
}

impl<A: Clone> Parity<A> {
    /// Asks every covered cell through `probe`, in a stable order
    /// (operations by name, actors as added), and reports every mismatch and
    /// every gap. Cells are probed one at a time, so a probe may share state.
    pub async fn run<F, Fut>(&self, mut probe: F) -> ParityReport
    where
        F: FnMut(Probe<A>) -> Fut,
        Fut: Future<Output = Observation>,
    {
        let mut cells = Vec::new();
        for operation in &self.operations {
            if self.exempt.contains_key(operation.name()) {
                continue;
            }
            for (actor, caller) in &self.actors {
                let key = (operation.name().to_owned(), actor.clone());
                let Some(expect) = self.expectations.get(&key) else {
                    continue;
                };
                let observed = probe(Probe {
                    operation: operation.clone(),
                    actor: actor.clone(),
                    caller: caller.clone(),
                })
                .await;
                let verdict = (self.classify)(&observed);
                cells.push(ProbedCell {
                    operation: key.0,
                    actor: key.1,
                    expected: expect.label().to_owned(),
                    matched: expect.holds(&observed, verdict),
                    observed,
                    verdict,
                });
            }
        }
        ParityReport {
            coverage: self.coverage(),
            operations: self
                .operations
                .iter()
                .map(|operation| operation.name().to_owned())
                .collect(),
            actors: self.actors.iter().map(|(name, _)| name.clone()).collect(),
            exempt: self.exempt.clone(),
            cells,
        }
    }
}
