use std::path::{Path, PathBuf};

use crucible_ir::ir::{AuthScheme, Service, Shape};
use crucible_ir::{Audience, Feature};
use crucible_policy::diff;

fn model(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/models")
        .join(name)
}

fn edited(edits: &[(&str, &str)]) -> Service {
    let mut package = crucible_lang::load_package(&model("channels")).unwrap();
    for (before, after) in edits {
        assert!(package.files[0].text.contains(before), "{before}");
        package.files[0].text = package.files[0].text.replace(before, after);
    }
    let compiled = crucible_lang::compile(&package, None);
    compiled
        .service
        .clone()
        .unwrap_or_else(|| panic!("{}", compiled.render()))
}

#[test]
fn channel_messages_are_reachable_and_connections_keep_their_permissions() {
    let service = edited(&[]);
    let [channel, supervisor] = service.channels.as_slice() else {
        panic!("expected two channels");
    };
    assert_eq!(channel.id.name(), "RunnerChannel");
    assert_eq!(channel.path, "/runner/socket");
    assert_eq!(
        channel.docs.as_deref(),
        Some("Job messages exchanged with a runner.")
    );
    assert_eq!(channel.auth.len(), 1);
    assert_eq!(service.auth_schemes[&channel.auth[0]], AuthScheme::Bearer);
    assert!(service.auth.is_empty() && service.operations[0].auth.is_empty());
    assert_eq!(channel.requirements.clauses()[0].permission, "connect");
    assert_eq!(
        channel.requirements.clauses()[0].bindings,
        [crucible_ir::ir::permissions::Binding::All]
    );
    assert!(
        channel
            .message_roots()
            .iter()
            .all(|id| matches!(service.shape(id), Some(Shape::Union(_))))
    );
    assert!(service.shapes.keys().any(|id| id.name() == "Hello"));
    assert!(supervisor.internal);

    let snapshot = crucible_ir::snapshot::write(&service, "test");
    let restored = crucible_ir::snapshot::read(&snapshot).unwrap();
    assert_eq!(crucible_ir::snapshot::write(&restored, "test"), snapshot);
    let external = crucible_ir::project(&restored, Audience::External).unwrap();
    assert_eq!(external.channels.len(), 1);
    assert!(external.shape(&supervisor.client_message).is_none());
    assert!(external.shape(&channel.server_message).is_some());
    assert!(
        external
            .require_capabilities(&Default::default())
            .unwrap_err()
            .to_string()
            .contains("RunnerChannel")
    );
    external
        .require_capabilities(&crucible_ir::Capabilities::new([Feature::Channels]))
        .unwrap();

    let unary = crucible_lang::load_service(&model("empty-service")).unwrap();
    let snapshot = crucible_ir::snapshot::write(&unary, "test");
    assert!(!snapshot.contains("\"channels\""));
    assert!(
        crucible_ir::snapshot::read(&snapshot)
            .unwrap()
            .channels
            .is_empty()
    );
}

#[test]
fn a_service_can_select_which_channels_it_declares() {
    let service = edited(&[(
        "    operations [Ping]",
        "    operations [Ping]\n    channels [RunnerChannel]",
    )]);
    assert_eq!(service.channels.len(), 1);
    assert_eq!(service.channels[0].id.name(), "RunnerChannel");
    assert!(
        service
            .shapes
            .keys()
            .all(|id| id.name() != "SupervisorRequest")
    );
}

#[test]
fn invalid_channel_declarations_report_every_problem() {
    let package = crucible_lang::load_package(&model("channel-refusals")).unwrap();
    let compiled = crucible_lang::compile(&package, None);
    assert!(compiled.service.is_none());
    let rendered = compiled.render();
    for expected in [
        "channel path conflicts with HTTP GET route",
        "channel path conflicts with example.channelrefusals#BoundToMessage",
        "absolute literal URI path",
        "permissions.channel-binding",
        "permissions.anonymous",
        "a channel declares its `path`",
        "`client message` must name a union",
        "a channel declares its `server message` union",
        "an anonymous channel cannot require bearer authentication",
        "a channel has one `requires bearer` clause",
    ] {
        assert!(rendered.contains(expected), "{expected}: {rendered}");
    }
}

#[test]
fn channel_compatibility_distinguishes_each_direction_and_connect_permissions() {
    let base = edited(&[]);
    let config = Default::default();
    for (before, after) in [
        (
            "    offer: string",
            "    offer: string\n    offerV2: string",
        ),
        ("    hello: Hello", "    hello: Hello\n    finish: string"),
        ("    requires connect on Runner(*)", "    requires none"),
        ("1..64", "1..128"),
    ] {
        let report = diff(&base, &edited(&[(before, after)]), &config);
        assert!(report.findings.is_empty(), "{report:?}");
    }
    for (before, after, rule) in [
        ("/runner/socket", "/runner/v2", "compatibility.channel"),
        ("    cancel: string", "", "compatibility.member"),
        ("offer: string", "offer: integer", "compatibility.channel"),
        ("    keepalive: string", "", "compatibility.member"),
        ("1..64", "2..64", "compatibility.constraints"),
        (
            "    path \"/supervisor/socket\"",
            "    path \"/supervisor/socket\"\n    requires bearer\n    requires none",
            "compatibility.auth",
        ),
    ] {
        assert!(
            diff(&base, &edited(&[(before, after)]), &config)
                .findings
                .iter()
                .any(|finding| finding.rule == rule),
            "{rule}: {before}"
        );
    }
    let without_permission = edited(&[("    requires connect on Runner(*)", "    requires none")]);
    assert!(
        diff(&without_permission, &base, &config)
            .findings
            .iter()
            .any(|finding| {
                finding.rule == "compatibility.authorization"
                    && finding.severity == crucible_policy::Severity::Error
            })
    );
    let mut without_channels = base.clone();
    without_channels.channels.clear();
    without_channels.auth_schemes.clear();
    let channel_only = crucible_ir::channel_only_shapes(&base);
    without_channels
        .shapes
        .retain(|id, _| !channel_only.contains(id));
    assert!(diff(&without_channels, &base, &config).findings.is_empty());
    assert!(
        diff(&base, &without_channels, &config)
            .findings
            .iter()
            .any(|finding| finding.rule == "compatibility.channel")
    );
}

#[test]
fn recursive_server_message_envelopes_can_add_variants() {
    let nested = (
        "    cancel: string\n}",
        "    cancel: string\n    nested: Nested\n}\n\nstructure Nested { event: RunnerEvent }",
    );
    let old = edited(&[nested]);
    let new = edited(&[
        nested,
        (
            "    offer: string",
            "    offer: string\n    offerV2: string",
        ),
    ]);
    let report = diff(&old, &new, &Default::default());
    assert!(report.findings.is_empty(), "{report:?}");
}
