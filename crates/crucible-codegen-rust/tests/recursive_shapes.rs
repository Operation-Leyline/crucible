//! A `.cru` model with recursive shapes (a union recurring directly and
//! through a list, a structure recurring through a list and a map) generates
//! a server module and an SDK that compile: recursive members are boxed
//! where Rust needs them, and validation walks the recursion.
#[path = "../../../tests/support/cargo_target.rs"]
mod cargo_target;

#[path = "common/compile.rs"]
mod compile;

use crucible_codegen_rust::{Options, generate};

const RECURSIVE: &str = include_str!("../../crucible-lang/tests/fixtures/recursive.cru");

fn service() -> crucible_ir::ir::Service {
    let package = crucible_lang::Package {
        namespace: "example.search".to_owned(),
        files: vec![crucible_lang::SourceFile {
            path: "recursive.cru".to_owned(),
            text: RECURSIVE.to_owned(),
        }],
        naming: Default::default(),
        imports: Vec::new(),
        dependencies: Vec::new(),
        dir: None,
        baseline: None,
        exports: Vec::new(),
    };
    let compiled = crucible_lang::compile(&package, None);
    let messages: Vec<_> = compiled
        .diagnostics
        .iter()
        .map(|d| &d.diagnostic.message)
        .collect();
    compiled
        .service
        .unwrap_or_else(|| panic!("recursive.cru: {messages:#?}"))
}

#[test]
fn server_code_compiles_for_recursive_shapes() {
    let source = generate(&service(), &Options::default()).unwrap();
    // The direct self-reference is the one Rust cannot size unboxed.
    assert!(source.contains("Box<"), "a recursive member is boxed");
    compile::server("recursive-server", source);
}

#[test]
fn sdk_compiles_for_recursive_shapes() {
    compile::sdk("recursive-sdk", &service());
}
