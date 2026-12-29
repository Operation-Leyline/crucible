use std::path::Path;

/// A package under `tests/models`, lowered.
pub fn load(name: &str) -> crucible_ir::ir::Service {
    compile_with(name, |text| text)
        .unwrap_or_else(|rendered| panic!("{name} compiles:\n{rendered}"))
}

/// A package under `tests/models` with every source file rewritten first;
/// the rendered diagnostics when it does not compile.
pub fn compile_with(
    name: &str,
    edit: impl Fn(String) -> String,
) -> Result<crucible_ir::ir::Service, String> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/models")
        .join(name);
    let mut package = crucible_lang::load_package(&dir).unwrap();
    for file in &mut package.files {
        file.text = edit(std::mem::take(&mut file.text).replace("\r\n", "\n"));
    }
    let compiled = crucible_lang::compile(&package, None);
    compiled.service.clone().ok_or_else(|| compiled.render())
}

/// The weather package with its sources rewritten first.
pub fn weather_with(edit: impl Fn(String) -> String) -> crucible_ir::ir::Service {
    compile_with("weather", edit).unwrap_or_else(|rendered| panic!("weather compiles:\n{rendered}"))
}

pub fn weather() -> crucible_ir::ir::Service {
    load("weather")
}
