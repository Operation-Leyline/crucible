#![cfg(feature = "rust")]

use crucible_codegen::{Client, Generator, RustServerOptions, Server};

mod common;

#[test]
fn unfinished_generators_report_channel_requirements() {
    let service = common::load("channels");
    let client = Client::Rust(Default::default());
    let external = client.emit(&service).unwrap_err().to_string();
    assert!(
        external.contains("RunnerChannel")
            && external.contains("unsupported target capability channels")
    );
    assert!(!external.contains("SupervisorChannel"));

    let server = Server::Rust(RustServerOptions::default());
    let internal = Generator::from(server)
        .emit(&service)
        .unwrap_err()
        .to_string();
    for name in ["RunnerChannel", "SupervisorChannel"] {
        assert!(internal.contains(name), "{internal}");
    }
}

#[cfg(feature = "docs")]
#[test]
fn generated_describe_json_lists_channel_contracts() {
    let service = common::load("channels");
    let docs = Generator::Docs.emit(&service).unwrap();
    let describe = docs
        .iter()
        .find(|file| file.path == "describe.json")
        .unwrap();
    let document: serde_json::Value = serde_json::from_str(&describe.contents).unwrap();
    let id = "example.channels#RunnerChannel";
    let channel = &document["channels"][id];
    let client = channel["clientMessage"].as_str().unwrap();
    assert_eq!(channel["path"], "/runner/socket");
    assert_eq!(channel["maxMessageBytes"], 131_072);
    assert_eq!(
        channel["requirements"]["clauses"][0]["permission"],
        "runner:connect"
    );
    assert_eq!(document["shapes"][client]["name"], "RunnerRequest");
    assert_eq!(document["channels"].as_object().unwrap().len(), 1);
}

#[cfg(feature = "cdk")]
#[test]
fn unfinished_infrastructure_reports_channels() {
    let service = common::load("channels");
    let error = Generator::Cdk {
        bindings: crucible_codegen::ProvisioningBindings {
            resources: Default::default(),
        },
        options: crucible_codegen::CdkOptions {
            package_name: "test-channels".into(),
            package_version: "1.0.0".into(),
            author: "Test".into(),
            repository_url: "https://example.com/test".into(),
            license: "MIT".into(),
            targets: Default::default(),
        },
    }
    .emit(&service)
    .unwrap_err()
    .to_string();
    assert!(error.contains("RunnerChannel"));
    assert!(error.contains("channels are not supported by infrastructure generators"));
}
