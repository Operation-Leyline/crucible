//! Shapes may be named like identifiers the generated code uses: `Option`,
//! `Fault`, `ErrorInfo`, `Validator`, `Validate`. The generated server module
//! and SDK must still compile, so each is checked with `cargo check`.
#[path = "../../../tests/support/cargo_target.rs"]
mod cargo_target;
mod common;

#[path = "common/compile.rs"]
mod compile;

use crucible_codegen_rust::{Options, generate};

fn service() -> crucible_ir::ir::Service {
    // An integer enum generates `from_i32 -> Option<Self>`.
    let mut service = common::load_replacing(
        "weather",
        "    createdAt?: timestamp { format epoch-seconds }\n}\n",
        "    createdAt?: timestamp { format epoch-seconds }\n    level?: Level\n}\n\nenum Level: integer {\n    LOW = 1\n    HIGH = 2\n}\n",
    );
    common::rename(
        &mut service,
        &[
            ("example.weather#Coordinates", "Option"),
            ("example.weather#ValidationField", "Validator"),
            ("example.weather#Location", "Validate"),
            ("example.weather#NotFoundError", "Fault"),
            ("example.weather#ConflictError", "ErrorInfo"),
        ],
    );
    service
}

#[test]
fn server_code_compiles_with_shapes_named_like_bare_identifiers() {
    let source = generate(&service(), &Options::default()).unwrap();
    compile::server("bare-identifiers-server", source);
}

#[test]
fn sdk_compiles_with_shapes_named_like_bare_identifiers() {
    compile::sdk("bare-identifiers-sdk", &service());
}
