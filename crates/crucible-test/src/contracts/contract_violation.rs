use std::fmt;

/// A runtime contract the service broke: which one, and each way it broke it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ContractViolation {
    /// The contract, as the check names it: `pagination: tampered tokens`.
    pub contract: String,
    pub problems: Vec<String>,
}

impl ContractViolation {
    pub(crate) fn new(contract: impl Into<String>, problem: impl Into<String>) -> Self {
        Self {
            contract: contract.into(),
            problems: vec![problem.into()],
        }
    }

    pub(crate) fn many(contract: impl Into<String>, problems: Vec<String>) -> Result<(), Self> {
        if problems.is_empty() {
            Ok(())
        } else {
            Err(Self {
                contract: contract.into(),
                problems,
            })
        }
    }
}

impl fmt::Display for ContractViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.problems.as_slice() {
            [one] => write!(f, "{}: {one}", self.contract),
            problems => {
                write!(f, "{}:", self.contract)?;
                for problem in problems {
                    write!(f, "\n  {problem}")?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for ContractViolation {}
