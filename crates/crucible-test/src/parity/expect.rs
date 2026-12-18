use crate::Observation;
use http::StatusCode;
use std::fmt;
use std::sync::Arc;

/// What an answer says about authorization, as a parity run reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Verdict {
    /// The request got past authentication and authorization: it succeeded,
    /// or failed for a reason of its own (a validation error, a missing
    /// resource, a conflict).
    Allow,
    /// A 403: the caller is known and may not do this.
    Deny,
    /// A 401: no credential, or one that was refused.
    Unauthenticated,
    /// A 5xx: the probe says nothing about authorization, and never matches.
    Failed,
}

impl Verdict {
    /// The default reading: 401 is `Unauthenticated`, 403 `Deny`, 5xx
    /// `Failed`, anything else `Allow`. A service that hides what a caller
    /// may not see answers 404 instead of 403; expect that with
    /// [`Expect::hidden`], or replace the reading with
    /// [`Parity::classify`](super::Parity::classify).
    pub fn classify(observation: &Observation) -> Self {
        match observation.status {
            StatusCode::UNAUTHORIZED => Self::Unauthenticated,
            StatusCode::FORBIDDEN => Self::Deny,
            status if status.is_server_error() => Self::Failed,
            _ => Self::Allow,
        }
    }
}

impl fmt::Display for Verdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Allow => "Allow",
            Self::Deny => "Deny",
            Self::Unauthenticated => "Unauthenticated",
            Self::Failed => "Failed",
        })
    }
}

/// What one actor asking one operation must be answered with.
#[derive(Clone)]
pub enum Expect {
    Allow,
    Deny,
    Unauthenticated,
    /// A rule of the caller's own over the whole answer, named for the
    /// matrix: "hidden" for a 404, "Deny with reason X", ...
    Satisfies {
        label: String,
        check: Arc<dyn Fn(&Observation) -> bool + Send + Sync>,
    },
}

impl Expect {
    pub fn satisfies(
        label: impl Into<String>,
        check: impl Fn(&Observation) -> bool + Send + Sync + 'static,
    ) -> Self {
        Self::Satisfies {
            label: label.into(),
            check: Arc::new(check),
        }
    }

    /// A 404: what a Crucible service answers a caller who may not know the
    /// resource exists (`NotFoundException`, or the service's own not-found).
    pub fn hidden() -> Self {
        Self::satisfies("Hidden", |observation| {
            observation.status == StatusCode::NOT_FOUND
        })
    }

    /// Whether `observation`, read as `verdict`, is what this expects.
    pub fn holds(&self, observation: &Observation, verdict: Verdict) -> bool {
        match self {
            Self::Allow => verdict == Verdict::Allow,
            Self::Deny => verdict == Verdict::Deny,
            Self::Unauthenticated => verdict == Verdict::Unauthenticated,
            Self::Satisfies { check, .. } => check(observation),
        }
    }

    pub fn label(&self) -> &str {
        match self {
            Self::Allow => "Allow",
            Self::Deny => "Deny",
            Self::Unauthenticated => "Unauthenticated",
            Self::Satisfies { label, .. } => label,
        }
    }
}

impl fmt::Debug for Expect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

impl fmt::Display for Expect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}
