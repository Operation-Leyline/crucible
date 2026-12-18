use crucible_ir::ir::Operation;
use std::sync::Arc;

/// One operation of the model, as a parity probe sees it.
#[derive(Clone, Debug)]
pub struct OperationRef {
    operation: Arc<Operation>,
}

impl OperationRef {
    pub(crate) fn new(operation: Operation) -> Self {
        Self {
            operation: Arc::new(operation),
        }
    }

    pub fn name(&self) -> &str {
        self.operation.name()
    }

    pub fn method(&self) -> &str {
        &self.operation.method
    }

    /// The route as modelled: `/books/{bookId}`.
    pub fn uri(&self) -> String {
        self.operation.uri.to_string()
    }

    /// Whether a caller must authenticate: the operation has an
    /// authentication scheme and is not `anonymous`.
    pub fn requires_authentication(&self) -> bool {
        !self.operation.anonymous && !self.operation.auth.is_empty()
    }

    /// The operation as lowered, for a probe that builds its request from
    /// the model (its labels, its input members, its requirements).
    pub fn ir(&self) -> &Operation {
        &self.operation
    }
}

/// One cell of the matrix, handed to the probe: ask `operation` as `caller`.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Probe<A> {
    pub operation: OperationRef,
    /// The actor's name in the matrix.
    pub actor: String,
    pub caller: A,
}
