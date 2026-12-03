use std::path::{Path, PathBuf};

use crucible_ir::ir::{ApiVersion, AuthScheme, Hook, Service, Shape, VersionStep};
use crucible_ir::{Audience, Diagnostics, Feature};
use crucible_policy::diff;

fn model(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/models")
        .join(name)
}

fn edited(edits: &[(&str, &str)]) -> Service {
    let compiled = compile_edited(edits, None);
    compiled
        .service
        .clone()
        .unwrap_or_else(|| panic!("{}", compiled.render()))
}

fn compile_edited(edits: &[(&str, &str)], selected: Option<&str>) -> crucible_lang::Compiled {
    let mut package = crucible_lang::load_package(&model("channels")).unwrap();
    for (before, after) in edits {
        assert!(package.files[0].text.contains(before), "{before}");
        package.files[0].text = package.files[0].text.replace(before, after);
    }
    crucible_lang::compile(&package, selected)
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
fn ambiguous_and_unselected_channels_report_diagnostics() {
    let compiled = compile_edited(
        &[(
            "service RunnerService",
            "service Other { version \"1\" protocol json }\n\nservice RunnerService",
        )],
        Some("RunnerService"),
    );
    assert!(compiled.service.is_none());
    assert!(compiled.render().contains("write `channels [..]`"));

    let compiled = compile_edited(
        &[
            (
                "    operations [Ping]",
                "    operations [Ping]\n    channels [RunnerChannel]",
            ),
            ("client message SupervisorRequest", "client message string"),
        ],
        None,
    );
    assert!(compiled.service.is_none());
    assert!(
        compiled
            .render()
            .contains("`client message` must name a union")
    );
}

#[test]
fn channels_inherit_auth_unless_anonymous() {
    let service = edited(&[
        ("    protocol json", "    protocol json\n    auth bearer"),
        ("    requires bearer\n", ""),
        (
            "internal channel SupervisorChannel",
            "internal anonymous channel SupervisorChannel",
        ),
    ]);
    assert_eq!(service.auth.len(), 1);
    assert_eq!(service.channels[0].auth, service.auth);
    assert!(service.channels[1].auth.is_empty());
}

#[test]
fn message_unions_require_a_variant_for_the_selected_audience() {
    let compiled = compile_edited(&[("    hello: Hello\n    keepalive: string\n", "")], None);
    assert!(compiled.service.is_none());
    assert!(compiled.render().contains("must have at least one variant"));

    let server = edited(&[
        ("hello: Hello", "internal hello: Hello"),
        ("keepalive: string", "internal keepalive: string"),
    ]);
    let diagnostics = crucible_ir::project(&server, Audience::External).unwrap_err();
    assert!(
        diagnostics
            .to_string()
            .contains("must have at least one public variant")
    );
}

#[test]
fn channel_requirements_must_be_grantable_by_the_services_roles() {
    let compiled = compile_edited(
        &[
            (
                "    resources [Runner]",
                "    resources [Runner]\n    scopes [runner]\n    roles [watcher]",
            ),
            (
                "    permission connect",
                "    permission watch = \"runner:watch\"\n    permission connect",
            ),
            (
                "union RunnerRequest",
                "scope runner = \"runner\" on Runner(*)\nrole watcher = \"watcher\" { at [runner] grants Runner [watch] }\n\nunion RunnerRequest",
            ),
        ],
        None,
    );
    assert!(compiled.service.is_none());
    let diagnostics = compiled.render();
    assert!(
        diagnostics.contains("roles.ungranted") && diagnostics.contains("`RunnerChannel`"),
        "{diagnostics}"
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
        ("    cancel: string", "", "compatibility.channel-message"),
        (
            "offer: string",
            "offer: integer",
            "compatibility.channel-message",
        ),
        ("    keepalive: string", "", "compatibility.channel-message"),
        ("1..64", "2..64", "compatibility.channel-message"),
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
fn making_a_public_channel_or_its_message_union_internal_breaks_the_contract() {
    let old = edited(&[]);
    for (before, after, expected) in [
        (
            "channel RunnerChannel",
            "internal channel RunnerChannel",
            "channel became internal",
        ),
        (
            "union RunnerRequest",
            "internal union RunnerRequest",
            "message union example.channels#RunnerRequest became internal",
        ),
    ] {
        let new = edited(&[(before, after)]);
        let report = diff(&old, &new, &Default::default());
        assert!(
            report
                .findings
                .iter()
                .any(|finding| finding.rule == "compatibility.channel"
                    && finding.message.contains(expected)),
            "{report:?}"
        );
    }
}

#[test]
fn one_channels_envelope_can_be_another_channels_payload() {
    let nested = (
        "internal channel SupervisorChannel",
        "internal union SupervisorEvent { nested: Nested }\n\ninternal structure Nested { event: RunnerEvent }\n\ninternal channel SupervisorChannel",
    );
    let root = (
        "client message SupervisorRequest\n    server message RunnerEvent",
        "client message SupervisorRequest\n    server message SupervisorEvent",
    );
    let old = edited(&[nested, root]);
    let new = edited(&[
        nested,
        root,
        (
            "    offer: string",
            "    offer: string\n    offerV2: string",
        ),
    ]);
    let report = diff(&old, &new, &Default::default());
    let message_findings: Vec<_> = report
        .findings
        .iter()
        .filter(|finding| finding.rule == "compatibility.channel-message")
        .collect();
    assert_eq!(message_findings.len(), 1, "{report:?}");
    assert!(message_findings[0].message.contains("`SupervisorChannel`"));
}

#[test]
fn channel_payload_findings_are_separate_from_http_migration_rules() {
    let payload = ("offer: string", "offer: RunnerStatus");
    let http_use = (
        "http GET \"/ping\"",
        "http GET \"/ping\"\n    output { status: RunnerStatus }",
    );
    let enumeration = (
        "union RunnerEvent",
        "enum RunnerStatus { READY = \"ready\" }\n\nunion RunnerEvent",
    );
    let old = edited(&[payload, http_use, enumeration]);
    let new = edited(&[
        payload,
        http_use,
        enumeration,
        (
            "READY = \"ready\"",
            "READY = \"ready\"\n    BUSY = \"busy\"",
        ),
    ]);
    let report = diff(&old, &new, &Default::default());
    for rule in ["compatibility.enum", "compatibility.channel-message"] {
        assert!(
            report.findings.iter().any(|finding| {
                finding.rule == rule && finding.shape == "example.channels#RunnerStatus"
            }),
            "{report:?}"
        );
    }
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

#[test]
fn hiding_a_server_message_variant_breaks_the_public_channel() {
    let old = edited(&[]);
    let new = edited(&[("    offer: string", "    internal offer: string")]);
    let report = diff(&old, &new, &Default::default());
    assert!(
        report.findings.iter().any(|finding| {
            finding.rule == "compatibility.channel-message"
                && finding.shape == "example.channels#RunnerEvent$offer"
                && finding
                    .message
                    .contains("server message variant was removed")
        }),
        "{report:?}"
    );
}

#[test]
fn a_type_only_reached_by_channels_is_removed_from_the_http_sdk() {
    let old = edited(&[(
        "http GET \"/ping\"",
        "http GET \"/ping\"\n    output { event: RunnerEvent }",
    )]);
    let new = edited(&[]);
    assert!(new.shape(&new.channels[0].server_message).is_some());
    let report = diff(&old, &new, &Default::default());
    assert!(
        report.findings.iter().any(|finding| {
            finding.rule == "compatibility.sdk"
                && finding.shape == "example.channels#RunnerEvent"
                && finding
                    .message
                    .contains("now reached only through channels")
        }),
        "{report:?}"
    );
}

#[test]
fn a_release_projection_keeps_channel_roots_and_channel_only_auth_schemes() {
    let older = edited(&[]);
    let newer = edited(&[
        ("version \"1\"", "version \"2\""),
        ("RunnerEvent", "JobEvent"),
    ]);
    // Exercise the IR's root redirection directly. The DSL restricts
    // `reshape` to structures, while undo works with shape IDs.
    let release = ApiVersion {
        name: older.version.clone(),
        service: Box::new(older.clone()),
        steps: vec![VersionStep::Hooked {
            kind: "reshape".into(),
            operations: Vec::new(),
            hook: Hook::Reshape {
                old: older.channels[0].server_message.clone(),
                new: newer.channels[0].server_message.clone(),
                members: Vec::new(),
                into: String::new(),
            },
            is_async: false,
            docs: None,
        }],
        release: Box::new(older),
        sunset: None,
        sunset_docs: None,
        docs: None,
        retired: Vec::new(),
        restored: Vec::new(),
        external: false,
    };
    let mut errors = Diagnostics::default();
    let projected =
        crucible_ir::versions::undo(&newer, &release, &mut errors, &mut Diagnostics::default());
    assert!(errors.is_empty(), "{errors}");
    let external = crucible_ir::project(&projected, Audience::External).unwrap();
    let [channel] = external.channels.as_slice() else {
        panic!("expected the public channel in the older release");
    };
    assert_eq!(channel.server_message.name(), "RunnerEvent");
    assert!(external.shape(&channel.server_message).is_some());
    assert!(external.shape(&newer.channels[0].server_message).is_none());
    assert!(external.auth.is_empty());
    assert_eq!(external.auth_schemes[&channel.auth[0]], AuthScheme::Bearer);
}
