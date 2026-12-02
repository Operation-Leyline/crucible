//! `models.ts`: data types for the service's shapes. Errors used as data
//! get fields interfaces here. Thrown errors have classes in `errors.ts`.

use crucible_ir::ShapeId;
use crucible_ir::ir::{Service, Shape, SimpleKind, Structure};

use crate::names::{Links, ModelTypes, documented_linked, literal, optional, property};

pub(crate) fn emit(service: &Service, links: &Links<'_>) -> String {
    let links = &links.naming("", crate::names::CLIENT_SCOPE, crate::names::ERRORS_SCOPE);
    let mut out = String::new();
    for (id, shape) in model_shapes(service, links.types) {
        out.push('\n');
        let name = links.types.name(id);
        match shape {
            Shape::IntEnum(values) => {
                documented_linked(&mut out, links, "", values.docs.as_deref(), &values.notes);
                out.push_str(&format!("export const {name} = {{\n"));
                for value in &values.values {
                    documented_linked(&mut out, links, "  ", value.docs.as_deref(), &value.notes);
                    out.push_str(&format!("  {}: {},\n", property(&value.name), value.value));
                }
                out.push_str("} as const;\n");
                documented_linked(
                    &mut out,
                    links,
                    "",
                    values.docs.as_deref().or(Some(
                        "Open integer values, including unrecognized server values.",
                    )),
                    &values.notes,
                );
                out.push_str(&format!(
                    "export type {name} = (typeof {name})[keyof typeof {name}] | (number & {{}});\n"
                ));
            }
            Shape::Unit { .. } => {}
            Shape::Simple(simple) => {
                documented_linked(&mut out, links, "", simple.docs.as_deref(), &simple.notes);
                let ts = match simple.kind {
                    SimpleKind::Boolean => "boolean",
                    SimpleKind::String => "string",
                    SimpleKind::Long | SimpleKind::BigInteger => "bigint",
                    SimpleKind::BigDecimal => "Decimal",
                    SimpleKind::Timestamp => "globalThis.Date",
                    SimpleKind::Document => "Document",
                    SimpleKind::Blob => "globalThis.Uint8Array",
                    _ => "number",
                };
                out.push_str(&format!("export type {name} = {ts};\n"));
            }
            Shape::Enum(values) => {
                documented_linked(&mut out, links, "", values.docs.as_deref(), &values.notes);
                out.push_str(&format!("export const {name} = {{\n"));
                for value in &values.values {
                    documented_linked(&mut out, links, "  ", value.docs.as_deref(), &value.notes);
                    out.push_str(&format!(
                        "  {}: {},\n",
                        property(&value.name),
                        literal(&value.value)
                    ));
                }
                out.push_str("} as const;\n");
                documented_linked(&mut out, links, "", values.docs.as_deref(), &values.notes);
                out.push_str(&format!(
                    "export type {name} = (typeof {name})[keyof typeof {name}];\n"
                ));
            }
            Shape::List(list) => {
                documented_linked(
                    &mut out,
                    links,
                    "",
                    crucible_codegen_common::documentation::model(shape).as_deref(),
                    &list.notes,
                );
                let item = links.types.ts_type(&list.member.target, "");
                let item = if list.sparse {
                    format!("({item} | null)")
                } else {
                    item
                };
                out.push_str(&format!("export type {name} = {item}[];\n"));
            }
            Shape::Map(map) => {
                documented_linked(
                    &mut out,
                    links,
                    "",
                    crucible_codegen_common::documentation::model(shape).as_deref(),
                    &map.notes,
                );
                let value = links.types.ts_type(&map.value.target, "");
                let value = if map.sparse {
                    format!("{value} | null")
                } else {
                    value
                };
                let record = match service.shape(&map.key.target) {
                    Some(Shape::Enum(_)) => format!(
                        "globalThis.Partial<globalThis.Record<{}, {value}>>",
                        links.types.ts_type(&map.key.target, "")
                    ),
                    _ => format!("globalThis.Record<string, {value}>"),
                };
                out.push_str(&format!("export type {name} = {record};\n"));
            }
            Shape::Structure(structure) => {
                documented_linked(
                    &mut out,
                    links,
                    "",
                    structure.docs.as_deref(),
                    &structure.notes,
                );
                out.push_str(&format!("export interface {name} {{\n"));
                fields(&mut out, links, structure);
                out.push_str("}\n");
            }
            Shape::Union(union) => {
                documented_linked(&mut out, links, "", union.docs.as_deref(), &union.notes);
                out.push_str(&format!("export type {name} =\n"));
                union_arms(&mut out, links, union);
            }
        }
    }
    let mut header = String::from(crate::HEADER);
    header.push_str(&crate::names::runtime_types(&out, &[]));
    header.push_str(&crate::names::doc_imports(&out, false));
    header + &out
}

/// Errors only need a data type when another model or operation names it.
fn model_shapes<'a>(service: &'a Service, types: &ModelTypes<'_>) -> Vec<(&'a ShapeId, &'a Shape)> {
    let mut shapes: Vec<(&ShapeId, &Shape)> = service
        .shapes
        .iter()
        .filter(|(id, shape)| {
            !id.is_prelude()
                && (!matches!(shape, Shape::Structure(s) if s.error.is_some())
                    || types.error_fields(id).is_some())
        })
        .collect();
    shapes.sort_by_key(|(id, _)| types.name(id));
    shapes
}

/// Interface members, one per line, each with its docs.
fn fields(out: &mut String, links: &Links<'_>, structure: &Structure) {
    for member in &structure.members {
        documented_linked(
            out,
            links,
            "  ",
            crucible_codegen_common::docs::member_documentation(member).as_deref(),
            &member.notes,
        );
        let marker = if optional(structure, member) { "?" } else { "" };
        let clear = if structure.input && member.clearable {
            " | null"
        } else {
            ""
        };
        out.push_str(&format!(
            "  {}{marker}: {}{clear};\n",
            property(&member.name),
            links.types.ts_type(&member.target, "")
        ));
    }
}

/// One arm per member, each forbidding the others: exactly one is set.
fn union_arms(out: &mut String, links: &Links<'_>, union: &Structure) {
    for member in &union.members {
        let others: String = union
            .members
            .iter()
            .filter(|other| other.name != member.name)
            .map(|other| format!(" {}?: never;", property(&other.name)))
            .collect();
        out.push_str("  | {\n");
        documented_linked(out, links, "      ", member.docs.as_deref(), &member.notes);
        out.push_str(&format!(
            "      {}: {};{others} $unknown?: never;\n    }}\n",
            property(&member.name),
            links.types.ts_type(&member.target, "")
        ));
    }
    let absent: String = union
        .members
        .iter()
        .map(|member| format!(" {}?: never;", property(&member.name)))
        .collect();
    out.push_str(&format!("  | (UnknownUnion & {{{absent} }})\n"));
    // Close the type alias.
    let trimmed = out.trim_end_matches('\n').len();
    out.truncate(trimmed);
    out.push_str(";\n");
}
