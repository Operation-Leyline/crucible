//! Compile generated server and SDK crates in the shared consumer cache.
use super::cargo_target;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crucible_codegen_rust::{ClientOptions, RuntimeDependency, emit_client_package};

fn check(manifest: &Path) {
    let output = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .args(["check", "--manifest-path"])
        .arg(manifest)
        .env("CARGO_TARGET_DIR", cargo_target::target_dir())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn crate_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join(name)
        .canonicalize()
        .unwrap()
}

pub fn server(name: &str, source: String) {
    let directory = tempfile::tempdir().unwrap();
    fs::create_dir_all(directory.path().join("src")).unwrap();
    fs::write(directory.path().join("src/lib.rs"), source).unwrap();
    fs::write(
        directory.path().join("Cargo.toml"),
        format!(
            "[package]\nname = '{name}'\nversion = '0.0.0'\nedition = '2024'\n[dependencies]\ncrucible-server-runtime-rust = {{ path = {:?} }}\n[workspace]\n",
            crate_path("crucible-server-runtime-rust")
        ),
    )
    .unwrap();
    check(&directory.path().join("Cargo.toml"));
}

pub fn sdk(name: &str, service: &crucible_ir::ir::Service) {
    let directory = tempfile::tempdir().unwrap();
    let files = emit_client_package(
        service,
        &ClientOptions {
            content_sha256: false,
            package_name: Some(name.into()),
            package_version: "0.0.0".into(),
            runtime: RuntimeDependency::Path(crate_path("crucible-client-runtime-rust")),
            metadata: Default::default(),
        },
    )
    .unwrap();
    for file in files {
        let path = directory.path().join(&file.path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, &file.contents).unwrap();
    }
    check(&directory.path().join("Cargo.toml"));
}
