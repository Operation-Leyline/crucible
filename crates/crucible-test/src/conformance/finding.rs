use std::fmt;

/// One way a response breaks the model.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Finding {
    /// Where: `body/book/title`, `header X-Revision`, or empty for the
    /// response as a whole.
    pub at: String,
    pub kind: FindingKind,
    pub message: String,
}

/// What kind of rule a [`Finding`] breaks, for a test that expects one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FindingKind {
    /// The status is not the one the operation, or the error, answers with.
    Status,
    /// A success from a request no operation serves.
    Unrouted,
    /// An error the operation (or, unrouted, the service) does not declare.
    UndeclaredError,
    /// The body is not what the model describes: not JSON, a body where the
    /// model has none, an error without its code.
    Body,
    /// A required member is absent.
    MissingMember,
    /// A member the model does not define, or one it carries elsewhere.
    UndeclaredMember,
    /// `null` where the member is neither clearable nor in a sparse collection.
    UnexpectedNull,
    /// A value of the wrong JSON type or encoding.
    Type,
    Length,
    Range,
    Pattern,
    /// A value outside its enum.
    Enum,
    UniqueItems,
    /// A union value that is not exactly one known arm.
    Union,
    /// A header the model binds that is absent, or not text.
    Header,
    /// The operation [`Contract::check_operation`](super::Contract::check_operation)
    /// was asked about does not exist.
    UnknownOperation,
}

impl Finding {
    pub(crate) fn new(
        at: impl Into<String>,
        kind: FindingKind,
        message: impl Into<String>,
    ) -> Self {
        Self {
            at: at.into(),
            kind,
            message: message.into(),
        }
    }
}

impl fmt::Display for Finding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.at.is_empty() {
            f.write_str(&self.message)
        } else {
            write!(f, "{}: {}", self.at, self.message)
        }
    }
}
