use std::collections::BTreeSet;
use std::fmt::Write;

use crucible_ir::Diagnostics;
use crucible_ir::ir::{Channel, Member, Service, Shape, SimpleKind};
use serde_json::{Map, Value, json};

use crate::names::{doc, literal};
use crate::schemas;

const EXPORTS: &[&str] = &[
    "ChannelConfig",
    "ChannelConnection",
    "ChannelError",
    "ChannelEvent",
    "ChannelReconnectConfig",
];

fn connect_name(channel: &Channel) -> String {
    format!("connect{}", channel.id.name())
}

pub(crate) fn check_names(service: &Service, client: &str, diagnostics: &mut Diagnostics) {
    if service.channels.is_empty() {
        return;
    }
    let mut names = BTreeSet::new();
    for channel in &service.channels {
        let name = connect_name(channel);
        if !names.insert(name.clone()) {
            diagnostics.push(
                &channel.id,
                format!("duplicate TypeScript channel export `{name}`"),
            );
        }
    }
    for (id, name) in service
        .shapes
        .keys()
        .filter(|id| !id.is_prelude())
        .map(|id| (id, service.name_of(id)))
        .chain([(&service.id, client)])
    {
        if EXPORTS.contains(&name) || names.contains(name) {
            diagnostics.push(
                id,
                format!("`{name}` collides with a TypeScript channel export"),
            );
        }
    }
}

pub(crate) fn index_exports(service: &Service) -> &'static str {
    if service.channels.is_empty() {
        ""
    } else {
        "export * from \"./channels.js\";\nexport { ChannelConnection, ChannelError } from \"./runtime.js\";\nexport type { ChannelConfig, ChannelEvent, ChannelReconnectConfig } from \"./runtime.js\";\n"
    }
}

pub(crate) fn emit(service: &Service, endpoint: Option<&str>) -> String {
    let converting = schemas::converting(service);
    let mut seen = BTreeSet::new();
    let mut pending: Vec<_> = service
        .channels
        .iter()
        .flat_map(Channel::message_roots)
        .collect();
    while let Some(id) = pending.pop() {
        if converting.contains(id) && seen.insert(id) {
            pending.extend(
                service
                    .shape(id)
                    .unwrap()
                    .members()
                    .into_iter()
                    .map(|member| &member.target),
            );
        }
    }
    let mut out = format!(
        "{}import type * as m from \"./models.js\";\nimport type {{ ChannelConfig, ChannelConnection, Schema }} from \"./runtime.js\";\nimport {{ bigDecimal, blob, boolean, channelBigInteger, checked, document, integer, list, map, number, openChannel, parseJson, string, structure, timestamp, union }} from \"./runtime.js\";\n",
        crate::HEADER
    );
    for id in seen {
        let shape = service.shape(id).unwrap();
        let member_schema = |member: &Member| {
            let name = if matches!(service.shape(&member.target), Some(Shape::Simple(simple))
                if simple.kind == SimpleKind::BigInteger)
            {
                "channelBigInteger".to_owned()
            } else {
                schemas::body_schema(service, &converting, member).unwrap()
            };
            let mut checks = member_checks(service, member);
            if let Some(Shape::Map(map)) = service.shape(&member.target) {
                let key = member_checks(service, &map.key);
                if !key.is_empty() {
                    checks.insert("key".into(), key.into());
                }
            }
            if checks.is_empty() {
                name
            } else {
                format!("checked({name}, {})", Value::Object(checks))
            }
        };
        let schema = schemas::shape_schema(service, id, shape, member_schema, true, true).unwrap();
        writeln!(
            out,
            "\nconst {}: Schema = {schema};",
            schemas::schema_name(service, id)
        )
        .unwrap();
    }
    let endpoint = endpoint.map_or_else(|| "undefined".to_owned(), literal);
    for channel in &service.channels {
        let connect = connect_name(channel);
        let path = literal(&channel.path);
        let client = service.name_of(&channel.client_message);
        let server = service.name_of(&channel.server_message);
        let client_schema = schemas::schema_name(service, &channel.client_message);
        let server_schema = schemas::schema_name(service, &channel.server_message);
        let bearer = !channel.anonymous
            && (channel.auth.is_empty() || channel.auth.iter().any(|id| service.is_bearer(id)));
        out.push('\n');
        // A path may hold `*/`, which the literal below keeps as written.
        doc(
            &mut out,
            "",
            Some(&format!("Open the WebSocket channel at {path}.")),
        );
        writeln!(
            out,
            "export function {connect}(config: ChannelConfig<m.{client}> = {{}}): Promise<ChannelConnection<m.{client}, m.{server}>> {{\n  return openChannel(config, {endpoint}, {path}, {bearer}, {client_schema}, {server_schema});\n}}"
        ).unwrap();
    }
    out
}

fn member_checks(service: &Service, member: &Member) -> Map<String, Value> {
    let mut checks = Map::new();
    let constraints = &member.constraints;
    if let Some(length) = &constraints.length {
        if let Some(min) = length.min {
            checks.insert("minLength".into(), json!(min));
        }
        if let Some(max) = length.max {
            checks.insert("maxLength".into(), json!(max));
        }
    }
    if let Some(range) = &constraints.range {
        if let Some(min) = &range.min {
            checks.insert("min".into(), json!(min.to_string()));
        }
        if let Some(max) = &range.max {
            checks.insert("max".into(), json!(max.to_string()));
        }
    }
    if let Some(pattern) = &constraints.pattern {
        checks.insert("pattern".into(), json!(pattern));
    }
    if constraints.unique_items {
        checks.insert("unique".into(), json!(true));
    }
    match service.shape(&member.target) {
        Some(Shape::Simple(simple)) if simple.kind == SimpleKind::Float => {
            checks.insert("float32".into(), json!(true));
        }
        Some(Shape::Unit { .. }) => {
            checks.insert("unit".into(), json!(true));
        }
        _ => {}
    }
    checks
}
