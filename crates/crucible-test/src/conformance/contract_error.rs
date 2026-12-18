/// A model a [`Contract`](super::Contract) cannot be built from.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ContractError {
    /// The compiled model or package did not load.
    #[error("the model did not load: {0}")]
    Model(String),
    /// A modelled pattern has no Rust regular expression.
    #[error("pattern {pattern:?} does not compile: {reason}")]
    Pattern { pattern: String, reason: String },
}
