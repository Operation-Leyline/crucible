use std::path::{Path, PathBuf};

pub fn models() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/models")
}

/// The shared test package `tests/models/<name>`.
pub fn model(name: &str) -> PathBuf {
    models().join(name)
}
