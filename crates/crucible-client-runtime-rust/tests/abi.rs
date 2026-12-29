#[path = "../../../tests/fixtures/runtime_abi.rs"]
mod runtime_abi;

#[test]
fn abi_versions_and_consumer_boundary() {
    runtime_abi::check("client", "crucible_client_runtime_rust::operation");
}
