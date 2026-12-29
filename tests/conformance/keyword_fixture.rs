use crucible_ir::ir::Service;
use std::path::{Path, PathBuf};

fn model_dir(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/models")
        .join(name)
}

pub fn load(name: &str) -> Service {
    crucible_lang::load_service(&model_dir(name)).unwrap_or_else(|e| panic!("{name}:\n{e}"))
}

/// The keyword fixture with a model named `class` beside its
/// keyword-named members.
pub fn keywords_with_class() -> Service {
    let mut package =
        crucible_lang::load_package(&model_dir("client-docs-surface-keywords")).unwrap();
    for file in &mut package.files {
        file.text = file
            .text
            .replace("\r\n", "\n")
            .replace("    output {\n", "    output {\n        detail?: class\n");
    }
    package.files.push(crucible_lang::SourceFile {
        path: "class.cru".into(),
        text: "structure class {\n    value?: string\n}\n".into(),
    });
    let compiled = crucible_lang::compile(&package, None);
    let rendered = compiled.render();
    compiled
        .service
        .unwrap_or_else(|| panic!("the edited fixture compiles:\n{rendered}"))
}
