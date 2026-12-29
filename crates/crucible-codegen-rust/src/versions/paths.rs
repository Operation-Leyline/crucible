use super::{BTreeSet, Diagnostics, Service, Shape, ShapeId, literal};

/// One step of a place in a value's JSON.
#[derive(Clone, PartialEq)]
pub(super) enum Step {
    Field(String),
    Items,
    Values,
}

/// Every place `target` sits in a value of `root`. A place inside a
/// recursive shape has no finite path; it is reported.
pub(super) fn places(
    service: &Service,
    root: Option<&ShapeId>,
    target: &ShapeId,
    operation: &ShapeId,
    diagnostics: &mut Diagnostics,
) -> Vec<Vec<Step>> {
    let Some(root) = root else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut stack = Vec::new();
    let mut recursive = false;
    walk(
        service,
        root,
        target,
        &mut stack,
        &mut Vec::new(),
        &mut out,
        &mut recursive,
    );
    if recursive {
        diagnostics.push(
            target,
            format!(
                "{target} sits inside a recursive shape of {operation}; converting it between API versions is not supported yet"
            ),
        );
    }
    out
}

fn walk(
    service: &Service,
    shape: &ShapeId,
    target: &ShapeId,
    stack: &mut Vec<ShapeId>,
    path: &mut Vec<Step>,
    out: &mut Vec<Vec<Step>>,
    recursive: &mut bool,
) {
    if shape == target {
        out.push(
            path.iter()
                .map(|step| match step {
                    Step::Field(name) => Step::Field(name.clone()),
                    Step::Items => Step::Items,
                    Step::Values => Step::Values,
                })
                .collect(),
        );
    }
    if stack.contains(shape) {
        if reaches(service, shape, target, &mut BTreeSet::new()) {
            *recursive = true;
        }
        return;
    }
    stack.push(shape.clone());
    match service.shape(shape) {
        Some(Shape::Structure(structure) | Shape::Union(structure)) => {
            for member in &structure.members {
                path.push(Step::Field(member.name.clone()));
                walk(service, &member.target, target, stack, path, out, recursive);
                path.pop();
            }
        }
        Some(Shape::List(list)) => {
            path.push(Step::Items);
            walk(
                service,
                &list.member.target,
                target,
                stack,
                path,
                out,
                recursive,
            );
            path.pop();
        }
        Some(Shape::Map(map)) => {
            path.push(Step::Values);
            walk(
                service,
                &map.value.target,
                target,
                stack,
                path,
                out,
                recursive,
            );
            path.pop();
        }
        _ => {}
    }
    stack.pop();
}

/// Whether a value of `shape` can hold a `target`.
pub(super) fn reaches(
    service: &Service,
    shape: &ShapeId,
    target: &ShapeId,
    seen: &mut BTreeSet<ShapeId>,
) -> bool {
    if shape == target {
        return true;
    }
    if !seen.insert(shape.clone()) {
        return false;
    }
    match service.shape(shape) {
        Some(Shape::Structure(structure) | Shape::Union(structure)) => structure
            .members
            .iter()
            .any(|member| reaches(service, &member.target, target, seen)),
        Some(Shape::List(list)) => reaches(service, &list.member.target, target, seen),
        // A key holds a value too: an enum value that keys a map.
        Some(Shape::Map(map)) => {
            reaches(service, &map.key.target, target, seen)
                || reaches(service, &map.value.target, target, seen)
        }
        _ => false,
    }
}

/// What `shape` is, for a message.
pub(super) fn kind(service: &Service, shape: &ShapeId) -> &'static str {
    match service.shape(shape) {
        Some(Shape::Structure(_)) => "a structure member",
        Some(Shape::Union(_)) => "a union member",
        Some(Shape::Enum(_)) => "an enum value",
        Some(Shape::IntEnum(_)) => "an intEnum value",
        _ => "a member",
    }
}

pub(super) fn segs(path: &[Step]) -> String {
    let items: Vec<String> = path
        .iter()
        .map(|step| match step {
            Step::Field(name) => format!("Seg::Field({})", literal(name)),
            Step::Items => "Seg::Items".to_owned(),
            Step::Values => "Seg::Values".to_owned(),
        })
        .collect();
    format!("&[{}]", items.join(", "))
}

/// The JSON name of `member` of structure `shape`.
pub(super) fn wire(service: &Service, shape: &ShapeId, member: &str) -> Option<String> {
    match service.shape(shape)? {
        Shape::Structure(structure) | Shape::Union(structure) => {
            Some(structure.member(member)?.name.clone())
        }
        _ => None,
    }
}

/// The wire value of enum or intEnum `shape`'s value `name`, as text.
pub(super) fn enum_wire(service: &Service, shape: &ShapeId, name: &str) -> Option<String> {
    match service.shape(shape)? {
        Shape::IntEnum(values) => values
            .values
            .iter()
            .find(|value| value.name == name)
            .map(|value| value.value.to_string()),
        _ => enum_value(service, shape, name),
    }
}

/// The wire value of enum `shape`'s member `name`.
pub(super) fn enum_value(service: &Service, shape: &ShapeId, name: &str) -> Option<String> {
    match service.shape(shape)? {
        Shape::Enum(values) => values
            .values
            .iter()
            .find(|value| value.name == name)
            .map(|value| value.value.clone()),
        _ => None,
    }
}

/// Whether a map reachable from `root` is keyed by `target`.
pub(super) fn keyed(service: &Service, root: Option<&ShapeId>, target: &ShapeId) -> bool {
    let Some(root) = root else {
        return false;
    };
    let mut stack = vec![root.clone()];
    let mut seen = BTreeSet::new();
    while let Some(id) = stack.pop() {
        if !seen.insert(id.clone()) {
            continue;
        }
        match service.shape(&id) {
            Some(Shape::Structure(structure) | Shape::Union(structure)) => {
                stack.extend(structure.members.iter().map(|m| m.target.clone()));
            }
            Some(Shape::List(list)) => stack.push(list.member.target.clone()),
            Some(Shape::Map(map)) => {
                if &map.key.target == target {
                    return true;
                }
                stack.push(map.value.target.clone());
            }
            _ => {}
        }
    }
    false
}
