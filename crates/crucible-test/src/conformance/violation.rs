use super::Finding;
use http::StatusCode;
use std::fmt;
use std::sync::{Arc, Mutex};

/// A response outside the model, as the [`ConformanceLayer`](super::ConformanceLayer) saw it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Violation {
    pub method: String,
    /// The request's path and query.
    pub target: String,
    pub status: StatusCode,
    pub findings: Vec<Finding>,
    /// The response body, lossily as text, for the failure message.
    pub body: String,
}

impl fmt::Display for Violation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "{} {} answered {} outside the model:",
            self.method,
            self.target,
            self.status.as_u16()
        )?;
        for finding in &self.findings {
            writeln!(f, "  {finding}")?;
        }
        write!(f, "body: {}", self.body)
    }
}

/// Collects violations instead of panicking, for a test that wants to look
/// at them (or a suite that reports them all at the end). Clones share one
/// list.
#[derive(Clone, Debug, Default)]
pub struct Recorder {
    violations: Arc<Mutex<Vec<Violation>>>,
}

impl Recorder {
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn record(&self, violation: Violation) {
        self.lock().push(violation);
    }

    /// The violations recorded so far.
    pub fn violations(&self) -> Vec<Violation> {
        self.lock().clone()
    }

    /// Takes the violations recorded so far, leaving none.
    pub fn take(&self) -> Vec<Violation> {
        std::mem::take(&mut *self.lock())
    }

    /// Panics listing every violation, if there is one.
    #[track_caller]
    pub fn assert_clean(&self) {
        let violations = self.violations();
        if !violations.is_empty() {
            let listed: Vec<String> = violations.iter().map(ToString::to_string).collect();
            panic!(
                "{} response(s) outside the model:\n{}",
                violations.len(),
                listed.join("\n")
            );
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Violation>> {
        // A test that panicked while holding the lock has already failed;
        // its list is still worth reading.
        self.violations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}
