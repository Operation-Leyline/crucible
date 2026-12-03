#![cfg(feature = "rust")]

use crucible_codegen::{Client, Generator, RustServerOptions, Server};

mod common;

#[test]
fn rust_server_and_client_generate_channel_bindings() {
    let service = common::load("channels");
    let server = Generator::from(Server::Rust(RustServerOptions::default()))
        .emit(&service)
        .unwrap();
    let server: String = server.iter().map(|file| file.contents.as_str()).collect();
    for name in [
        "RunnerChannelHandler",
        "RunnerChannelSender",
        "RunnerChannelConnection",
        "RunnerChannelConnect",
        // The internal channel is in the server audience.
        "SupervisorChannelHandler",
    ] {
        assert!(server.contains(name), "{name}");
    }
    let client = Client::Rust(Default::default()).emit(&service).unwrap();
    let client: String = client.iter().map(|file| file.contents.as_str()).collect();
    assert!(client.contains("RunnerChannelClient"));
    assert!(
        client.contains("\"/runner/socket\", false, \"\""),
        "a public channel is public in the client's ChannelInfo"
    );
    // The internal channel is not in the external client.
    assert!(!client.contains("SupervisorChannel"));
}

#[cfg(feature = "ts")]
#[test]
fn typescript_channel_generation_projects_the_client_audience() {
    let service = common::load("channels");
    let client = Client::Ts(crucible_codegen::TsOptions {
        package_name: "channels".into(),
        package_version: "1.0.0".into(),
        client_name: None,
        endpoint: None,
        middleware: vec![],
        package_json: None,
        metadata: Default::default(),
    });
    let external = client.emit(&service).unwrap();
    let channels = external
        .iter()
        .find(|file| file.path == "src/channels.ts")
        .unwrap();
    assert!(channels.contents.contains("connectRunnerChannel"));
    assert!(
        channels
            .contents
            .contains("ChannelConnection<m.RunnerRequest, m.RunnerEvent>")
    );
    assert!(!channels.contents.contains("SupervisorChannel"));
    let internal = Generator::Client(client)
        .emit_for_audience(&service, crucible_codegen::Audience::Internal)
        .unwrap();
    assert!(
        internal.iter().any(|file| file.path == "src/channels.ts"
            && file.contents.contains("connectSupervisorChannel"))
    );
}

#[cfg(feature = "docs")]
#[test]
fn generated_describe_json_lists_channel_contracts() {
    let service = common::load("channels");
    let docs = Generator::Docs.emit(&service).unwrap();
    let reference = docs
        .iter()
        .find(|file| file.path == "src/index.md")
        .unwrap();
    assert!(reference.contents.contains("### RunnerChannel"));
    assert!(reference.contents.contains("/runner/socket"));
    assert!(!reference.contents.contains("SupervisorChannel"));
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

#[cfg(feature = "openapi")]
#[test]
fn openapi_lists_channel_contracts() {
    let service = common::load("channels");
    let files = Generator::OpenApi(Default::default())
        .emit(&service)
        .unwrap();
    let document: serde_json::Value = serde_json::from_str(&files[0].contents).unwrap();
    let channels = document["x-crucible-channels"].as_object().unwrap();
    assert_eq!(channels.len(), 1);
    assert_eq!(
        channels["example.channels#RunnerChannel"]["path"],
        "/runner/socket"
    );
}

#[test]
fn the_client_channel_info_carries_the_models_internal_flag() {
    let mut service = common::load("channels");
    for channel in &mut service.channels {
        channel.internal = true;
    }
    // Generate directly: the audience filter would otherwise leave no
    // internal channel in the external client.
    let client = crucible_codegen_rust::generate_client(&service).unwrap();
    assert!(
        client.contains("\"/runner/socket\", true, \"\""),
        "an internal channel says so in the client's ChannelInfo"
    );
}
