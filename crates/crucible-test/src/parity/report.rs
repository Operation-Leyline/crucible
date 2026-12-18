use super::Verdict;
use crate::Observation;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// What a matrix leaves out of the model, or names that the model lacks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Coverage {
    /// `(operation, actor)` cells with no expectation, on operations not exempt.
    pub uncovered: Vec<(String, String)>,
    /// Operations the matrix names that the model does not declare: a
    /// renamed or removed operation the matrix still describes.
    pub unknown_operations: BTreeSet<String>,
    /// Actors an expectation names that were never added.
    pub unknown_actors: BTreeSet<String>,
    /// Exemptions without a reason.
    pub unreasoned: BTreeSet<String>,
    /// Exempt operations that also have expectations: one of the two is stale.
    pub exempt_but_expected: BTreeSet<String>,
    /// The matrix has no actors, so it checks nothing.
    pub no_actors: bool,
}

impl Coverage {
    pub fn is_complete(&self) -> bool {
        self == &Self::default()
    }
}

/// One probed cell.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct ProbedCell {
    pub operation: String,
    pub actor: String,
    /// The expectation's label.
    pub expected: String,
    pub observed: Observation,
    pub verdict: Verdict,
    pub matched: bool,
}

/// The outcome of [`Parity::run`](super::Parity::run): every probed cell and
/// every gap. Its `Display` is the matrix, each cell marked, then the
/// details of what differs.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct ParityReport {
    pub coverage: Coverage,
    pub cells: Vec<ProbedCell>,
    pub operations: Vec<String>,
    pub actors: Vec<String>,
    pub exempt: BTreeMap<String, String>,
}

impl ParityReport {
    /// Every cell matched and the matrix covers the model.
    pub fn is_ok(&self) -> bool {
        self.coverage.is_complete() && self.cells.iter().all(|cell| cell.matched)
    }

    pub fn mismatches(&self) -> impl Iterator<Item = &ProbedCell> {
        self.cells.iter().filter(|cell| !cell.matched)
    }

    /// Panics with the matrix unless [`is_ok`](Self::is_ok).
    #[track_caller]
    pub fn assert_ok(&self) {
        assert!(self.is_ok(), "{self}");
    }

    fn cell(&self, operation: &str, actor: &str) -> String {
        if self.exempt.contains_key(operation) {
            return "-".into();
        }
        match self
            .cells
            .iter()
            .find(|cell| cell.operation == operation && cell.actor == actor)
        {
            Some(cell) if cell.matched => "ok".into(),
            Some(cell) => format!("{} -> {} ({})", cell.expected, cell.verdict, cell.observed),
            None => "?".into(),
        }
    }
}

impl fmt::Display for ParityReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mismatches = self.mismatches().count();
        writeln!(
            f,
            "authorization parity: {} operations x {} actors, {} cells probed, {} mismatched, {} uncovered",
            self.operations.len(),
            self.actors.len(),
            self.cells.len(),
            mismatches,
            self.coverage.uncovered.len(),
        )?;
        // The matrix: one row per operation, one column per actor.
        let mut rows = vec![
            std::iter::once("operation".to_owned())
                .chain(self.actors.iter().cloned())
                .collect::<Vec<_>>(),
        ];
        for operation in &self.operations {
            rows.push(
                std::iter::once(operation.clone())
                    .chain(self.actors.iter().map(|actor| self.cell(operation, actor)))
                    .collect(),
            );
        }
        let columns = self.actors.len() + 1;
        let widths: Vec<usize> = (0..columns)
            .map(|column| rows.iter().map(|row| row[column].len()).max().unwrap_or(0))
            .collect();
        for row in &rows {
            let line: Vec<String> = row
                .iter()
                .zip(&widths)
                .map(|(text, width)| format!("{text:width$}"))
                .collect();
            writeln!(f, "  {}", line.join(" | ").trim_end())?;
        }
        writeln!(f, "  (ok: as expected; ?: no expectation; -: exempt)")?;
        if mismatches > 0 {
            writeln!(f, "mismatches:")?;
            for cell in self.mismatches() {
                writeln!(
                    f,
                    "  {} as {}: expected {}, observed {} ({})",
                    cell.operation, cell.actor, cell.expected, cell.verdict, cell.observed
                )?;
            }
        }
        let coverage = &self.coverage;
        if !coverage.uncovered.is_empty() {
            writeln!(f, "uncovered (neither expected nor exempt):")?;
            for (operation, actor) in &coverage.uncovered {
                writeln!(f, "  {operation} as {actor}")?;
            }
        }
        let lists = [
            (
                "operations the model does not declare",
                &coverage.unknown_operations,
            ),
            ("actors never added", &coverage.unknown_actors),
            ("exemptions without a reason", &coverage.unreasoned),
            (
                "exempt operations that also have expectations",
                &coverage.exempt_but_expected,
            ),
        ];
        for (title, names) in lists {
            if !names.is_empty() {
                let names: Vec<&str> = names.iter().map(String::as_str).collect();
                writeln!(f, "{title}: {}", names.join(", "))?;
            }
        }
        if coverage.no_actors {
            writeln!(f, "the matrix has no actors")?;
        }
        Ok(())
    }
}
