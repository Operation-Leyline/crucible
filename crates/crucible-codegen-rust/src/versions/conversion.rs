use std::collections::{BTreeMap, BTreeSet};

use crucible_ir::ir::{Hook, Operation, ResponseMode, RetypeBy, Service, Shape, VersionStep};
use crucible_ir::{Diagnostics, ShapeId};

use super::paths::{Step, enum_value, enum_wire, keyed, kind, places, reaches, segs, wire};
use super::{Methods, RT, hook_method, module_path, operation};
use crate::names::{function, literal};

/// One conversion of a JSON value at a place: `hook` marks one that calls
/// the service, which owns everything inside its place.
struct Item {
    at: Vec<Step>,
    text: String,
    hook: bool,
    /// A `require .. by hook`: adds one member, reading the older value
    /// as it arrived, so it runs before the step's other conversions.
    fill: bool,
}

/// Generated code and whether the typed plan contains no conversion work.
pub(super) struct ConversionPlan {
    pub(super) code: String,
    pub(super) empty: bool,
}

/// How `operation` crosses from version `step` to the next. `orphans` holds
/// the steps already reported for naming a shape neither release has, by
/// version and position, so each is reported once.
pub(super) fn conversion(
    models: &[&Service],
    current: &Service,
    step: usize,
    operation: &ShapeId,
    methods: &mut Methods,
    orphans: &mut BTreeSet<(usize, usize)>,
    diagnostics: &mut Diagnostics,
) -> ConversionPlan {
    let (old, new) = (models[step], models[step + 1]);
    let steps: &[VersionStep] = &current.versions[step].steps;
    let (Some(old_op), Some(new_op)) = (
        self::operation(old, operation),
        self::operation(new, operation),
    ) else {
        return refused("the operation is not in every later version");
    };
    let mut upgrade: Vec<Item> = Vec::new();
    let mut downgrade: Vec<Item> = Vec::new();
    let mut errors = Vec::new();
    let version = &current.versions[step].name;
    let next = current
        .versions
        .get(step + 1)
        .map_or(current.version.as_str(), |next| next.name.as_str());
    let stream = old_op.response_mode == ResponseMode::ServerStream;
    let mut refusal = if old_op.response_mode != new_op.response_mode {
        diagnostics.push(
            operation,
            format!(
                "response cardinality changed between unary and streaming in API versions {version} and {next}; give the new operation a distinct name and keep a handler for the older operation"
            ),
        );
        Some("response cardinality changed")
    } else {
        None
    };
    // Whether a step on `old_shape` and `new_shape` bears on this
    // operation: a value of it reaches the shape on either side, map keys
    // included.
    let concerns = |old_shape: &ShapeId, new_shape: &ShapeId| {
        let touches = |service: &Service, op: &Operation, shape: &ShapeId| {
            op.input
                .iter()
                .chain(&op.output)
                .chain(&op.errors)
                .any(|root| reaches(service, root, shape, &mut BTreeSet::new()))
        };
        touches(old, old_op, old_shape) || touches(new, new_op, new_shape)
    };
    // A step whose subject its release does not have. Lowering checks
    // every step against these two models, so only an edited IR gets
    // here; skipping the step would serve the older version wrong without
    // a word. `conversion` runs once per operation and migration, so this
    // is reported once for each operation the step bears on. A step whose
    // shape neither release has bears on none, and is reported once.
    let unresolved = |(old_shape, new_shape): (&ShapeId, &ShapeId),
                      at: usize,
                      subject: &ShapeId,
                      release: &str,
                      text: &str,
                      diagnostics: &mut Diagnostics,
                      orphans: &mut BTreeSet<(usize, usize)>| {
        if old.shape(old_shape).is_none() && new.shape(new_shape).is_none() {
            if orphans.insert((step, at)) {
                diagnostics.push(
                    subject,
                    format!(
                        "`{text}`, in the migration from API version {version}, names {subject}, which neither API version {version} nor {next} has; no operation is converted across it"
                    ),
                );
            }
        } else if concerns(old_shape, new_shape) {
            diagnostics.push(
                subject,
                format!(
                    "`{text}`, in the migration from API version {version}, names {subject}, which API version {release} does not have; {} is not converted across it",
                    operation.name()
                ),
            );
        }
    };
    let inside_error = |shape: &ShapeId, what: &str, diagnostics: &mut Diagnostics| {
        for error in &new_op.errors {
            // A map key is not a place, so a value keying a map inside the
            // error is looked for apart, as `reaches` follows keys.
            if !places(new, Some(error), shape, operation, diagnostics).is_empty()
                || keyed(new, Some(error), shape)
            {
                diagnostics.push(
                    shape,
                    format!(
                        "{what} inside error {error} is not converted for API version {version} yet"
                    ),
                );
            }
        }
    };
    // Every value the migration's steps change in one enum, by direction
    // (`true` upgrades) and enum: one map each, so a value is looked up once
    // and one step never rewrites what another wrote.
    let mut maps: BTreeMap<(bool, &ShapeId), Vec<(String, String)>> = BTreeMap::new();
    let mut union_tags: BTreeMap<&ShapeId, Vec<(String, String)>> = BTreeMap::new();
    for (at, item) in steps.iter().enumerate() {
        match item {
            VersionStep::Rename {
                old: old_shape,
                new: new_shape,
                from,
                to,
                ..
            } => {
                let text = format!("rename {}.{from} -> {to}", old_shape.name());
                // An enum value renamed: the rename gives both wire values,
                // so a value maps to the next version's on the way in and
                // back on the way out. An unchanged one converts nothing.
                if let (Some(before), Some(after)) = (
                    enum_wire(old, old_shape, from),
                    enum_wire(new, new_shape, to),
                ) {
                    if !concerns(old_shape, new_shape) {
                        continue;
                    }
                    let strings = (
                        matches!(old.shape(old_shape), Some(Shape::Enum(_))),
                        matches!(new.shape(new_shape), Some(Shape::Enum(_))),
                    );
                    if strings.0 != strings.1 {
                        // The compiler refuses it: `1` and `"1"` read the
                        // same as text, but not as JSON.
                        diagnostics.push(
                            &new_shape.with_member(to),
                            format!(
                                "`{text}`, in the migration from API version {version}, renames between a string enum and an integer one, whose values differ in JSON type; {} is not converted across it",
                                operation.name()
                            ),
                        );
                        continue;
                    }
                    if before == after {
                        continue;
                    }
                    if !strings.0 {
                        // The compiler refuses it: an intEnum's number is
                        // what older clients send.
                        diagnostics.push(
                            &new_shape.with_member(to),
                            format!(
                                "`{text}`, in the migration from API version {version}, changes an intEnum value's number, which is not converted for {} yet",
                                operation.name()
                            ),
                        );
                        continue;
                    }
                    for (service, root, shape, side) in [
                        (old, old_op.input.as_ref(), old_shape, "input"),
                        (new, new_op.output.as_ref(), new_shape, "output"),
                    ] {
                        if keyed(service, root, shape) {
                            diagnostics.push(
                                shape,
                                format!(
                                    "{} keys a map in {operation}'s {side}; map keys are not converted for API version {version} yet",
                                    shape.name()
                                ),
                            );
                        }
                    }
                    inside_error(new_shape, "a renamed enum value", diagnostics);
                    maps.entry((true, old_shape))
                        .or_default()
                        .push((before.clone(), after.clone()));
                    maps.entry((false, new_shape))
                        .or_default()
                        .push((after, before));
                    continue;
                }
                let (Some(from_wire), Some(to_wire)) =
                    (wire(old, old_shape, from), wire(new, new_shape, to))
                else {
                    let has = |service: &Service, shape: &ShapeId, name: &str| {
                        wire(service, shape, name).is_some()
                            || enum_wire(service, shape, name).is_some()
                    };
                    if !has(old, old_shape, from) {
                        unresolved(
                            (old_shape, new_shape),
                            at,
                            &old_shape.with_member(from),
                            version,
                            &text,
                            diagnostics,
                            orphans,
                        );
                    } else if !has(new, new_shape, to) {
                        unresolved(
                            (old_shape, new_shape),
                            at,
                            &new_shape.with_member(to),
                            next,
                            &text,
                            diagnostics,
                            orphans,
                        );
                    } else if concerns(old_shape, new_shape) {
                        // Both sides are there, but one is a structure's
                        // member and the other an enum's value.
                        diagnostics.push(
                            &new_shape.with_member(to),
                            format!(
                                "`{text}`, in the migration from API version {version}, names {} in API version {version} and {} in API version {next}; {} is not converted across it",
                                kind(old, old_shape),
                                kind(new, new_shape),
                                operation.name()
                            ),
                        );
                    }
                    continue;
                };
                for at in places(
                    old,
                    old_op.input.as_ref(),
                    old_shape,
                    operation,
                    diagnostics,
                ) {
                    let text = format!(
                        "Transform::Rename {{ at: {}, from: {}, to: {} }}",
                        segs(&at),
                        literal(&from_wire),
                        literal(&to_wire)
                    );
                    upgrade.push(Item {
                        at,
                        text,
                        hook: false,
                        fill: false,
                    });
                }
                if stream && matches!(new.shape(new_shape), Some(Shape::Union(_))) {
                    union_tags
                        .entry(new_shape)
                        .or_default()
                        .push((to_wire, from_wire));
                } else {
                    for at in places(
                        new,
                        new_op.output.as_ref(),
                        new_shape,
                        operation,
                        diagnostics,
                    ) {
                        let text = format!(
                            "Transform::Rename {{ at: {}, from: {}, to: {} }}",
                            segs(&at),
                            literal(&to_wire),
                            literal(&from_wire)
                        );
                        downgrade.push(Item {
                            at,
                            text,
                            hook: false,
                            fill: false,
                        });
                    }
                }
                inside_error(new_shape, "a member renamed", diagnostics);
            }
            VersionStep::Require {
                old: old_shape,
                new: new_shape,
                member,
                default,
                ..
            } => {
                let Some(member_wire) = wire(new, new_shape, member) else {
                    unresolved(
                        (old_shape, new_shape),
                        at,
                        &new_shape.with_member(member),
                        next,
                        &format!("require {}.{member} default ..", new_shape.name()),
                        diagnostics,
                        orphans,
                    );
                    continue;
                };
                let value = serde_json::to_string(default).expect("JSON value");
                for at in places(
                    old,
                    old_op.input.as_ref(),
                    old_shape,
                    operation,
                    diagnostics,
                ) {
                    let text = format!(
                        "Transform::Default {{ at: {}, member: {}, value: {} }}",
                        segs(&at),
                        literal(&member_wire),
                        literal(&value)
                    );
                    upgrade.push(Item {
                        at,
                        text,
                        hook: false,
                        fill: false,
                    });
                }
            }
            VersionStep::AddEnumValue {
                old: old_shape,
                new: new_shape,
                value,
                downgrade: replacement,
                ..
            } => {
                if matches!(new.shape(new_shape), Some(Shape::Union(_))) {
                    if !concerns(old_shape, new_shape) {
                        continue;
                    }
                    if stream
                        && let (Some(from), Some(to)) = (
                            wire(new, new_shape, value),
                            wire(old, old_shape, replacement),
                        )
                    {
                        inside_error(new_shape, "an added union variant", diagnostics);
                        union_tags.entry(new_shape).or_default().push((from, to));
                        continue;
                    }
                }
                if !matches!(new.shape(new_shape), Some(Shape::Enum(_))) {
                    diagnostics.push(
                        new_shape,
                        format!(
                            "`add {}.{value} downgrade ..` on a union or intEnum is not converted for API version {version} yet",
                            new_shape.name()
                        ),
                    );
                    continue;
                }
                // The value is the next version's; the downgrade, this one's.
                let text = format!("add {}.{value} downgrade {replacement}", new_shape.name());
                let (Some(from), Some(to)) = (
                    enum_value(new, new_shape, value),
                    enum_value(old, old_shape, replacement),
                ) else {
                    match enum_value(new, new_shape, value) {
                        None => unresolved(
                            (old_shape, new_shape),
                            at,
                            &new_shape.with_member(value),
                            next,
                            &text,
                            diagnostics,
                            orphans,
                        ),
                        Some(_) => unresolved(
                            (old_shape, new_shape),
                            at,
                            &old_shape.with_member(replacement),
                            version,
                            &text,
                            diagnostics,
                            orphans,
                        ),
                    }
                    continue;
                };
                if keyed(new, new_op.output.as_ref(), new_shape) {
                    diagnostics.push(
                        new_shape,
                        format!(
                            "{} keys a map in {operation}'s output; map keys are not converted for API version {version} yet",
                            new_shape.name()
                        ),
                    );
                }
                inside_error(new_shape, "an added enum value", diagnostics);
                maps.entry((false, new_shape)).or_default().push((from, to));
            }
            VersionStep::AddError {
                operation: target,
                error,
                downgrade: replacement,
                members,
                ..
            } if target == operation => {
                if !stream
                    && models[step + 1..]
                        .iter()
                        .any(|model| self::operation(model, operation).is_none())
                {
                    // A legacy handler answers with its release's errors,
                    // which the current model may not declare.
                    diagnostics.push(
                        error,
                        format!(
                            "an error downgrade on {}, which a later version removes, is not converted yet",
                            operation.name()
                        ),
                    );
                    continue;
                }
                // Unary errors keep their current-model representation.
                // Streams may map again at the next edge, using that release's
                // own error types and the field names the mapping declares.
                let (source_model, target_model, target_release) = if stream {
                    (new, old, version.as_str())
                } else {
                    (current, current, "the current model")
                };
                if source_model.shape(error).is_none() {
                    let source_release = if stream { next } else { "the current model" };
                    diagnostics.push(
                        error,
                        format!(
                            "`add {}.errors {} downgrade {}`, in the migration from API version {version}, names {error}, which {source_release} does not have; {} is not converted across it",
                            operation.name(),
                            error.name(),
                            replacement.name(),
                            operation.name()
                        ),
                    );
                    continue;
                }
                let Some(Shape::Structure(older)) = target_model.shape(replacement) else {
                    diagnostics.push(
                        replacement,
                        format!(
                            "error {replacement}, which older clients get in place of {error}, is not in {target_release}"
                        ),
                    );
                    continue;
                };
                let mut pairs = Vec::new();
                for (to, from) in members {
                    if let (Some(target), Some(source)) =
                        (older.member(to), member_of(source_model, error, from))
                        && target.required
                        && target.default.is_none()
                        && !(source.required || source.default.is_some())
                    {
                        diagnostics.push(
                            replacement,
                            format!(
                                "{} requires `{to}`, but `{from}` is optional on {}; an error without it could not reach older clients",
                                replacement.name(),
                                error.name()
                            ),
                        );
                    }
                    match (older.member(to), wire(source_model, error, from)) {
                        (Some(to), Some(from)) => {
                            pairs.push(format!("({}, {})", literal(&to.name), literal(&from)))
                        }
                        _ => {
                            let models = if stream {
                                "the API models have"
                            } else {
                                "the current model has"
                            };
                            diagnostics.push(
                                replacement,
                                format!(
                                    "{models} no `{to}` on {} or no `{from}` on {}, which the step from API version {version} maps",
                                    replacement.name(),
                                    error.name()
                                ),
                            );
                        }
                    }
                }
                let unfilled: Vec<&str> = older
                    .members
                    .iter()
                    .filter(|member| member.required && member.default.is_none())
                    .filter(|member| !members.iter().any(|(to, _)| to == &member.name))
                    .map(|member| member.name.as_str())
                    .collect();
                if !unfilled.is_empty() {
                    diagnostics.push(
                        replacement,
                        format!(
                            "{} now requires `{}`, which the step from API version {version} does not fill; older clients could not be sent it",
                            replacement.name(),
                            unfilled.join("`, `")
                        ),
                    );
                }
                let constructor = if stream {
                    format!(
                        "{RT}::versioning::stream_downgrade_to::<super::super::{}{}>",
                        module_path(models, current, step),
                        old.name_of(replacement)
                    )
                } else {
                    format!(
                        "downgrade_to::<super::super::super::{}>",
                        current.name_of(replacement)
                    )
                };
                errors.push(format!(
                    "ErrorDowngrade {{ from: {}, to: {constructor}, members: &[{}] }}",
                    literal(&error.to_string()),
                    pairs.join(", ")
                ));
            }
            VersionStep::Hooked {
                kind,
                hook,
                is_async,
                ..
            } => match hook {
                Hook::Reshape {
                    old: old_shape,
                    new: new_shape,
                    ..
                } => {
                    let text = format!("reshape {}", old_shape.name());
                    let structure = |service: &Service, shape: &ShapeId| {
                        matches!(service.shape(shape), Some(Shape::Structure(_)))
                    };
                    if !structure(old, old_shape) {
                        unresolved(
                            (old_shape, new_shape),
                            at,
                            old_shape,
                            version,
                            &text,
                            diagnostics,
                            orphans,
                        );
                        continue;
                    }
                    if !structure(new, new_shape) {
                        unresolved(
                            (old_shape, new_shape),
                            at,
                            new_shape,
                            next,
                            &text,
                            diagnostics,
                            orphans,
                        );
                        continue;
                    }
                    let name = function(old_shape.name());
                    let ups = places(
                        old,
                        old_op.input.as_ref(),
                        old_shape,
                        operation,
                        diagnostics,
                    );
                    if !ups.is_empty() {
                        let key = hook_method(
                            models,
                            current,
                            methods,
                            step,
                            &format!("upgrade_{name}"),
                            &format!(
                                "`reshape {}`: an older request's value, as the next version reads it.",
                                old_shape.name()
                            ),
                            (step, old_shape),
                            (step + 1, new_shape),
                            *is_async,
                            operation,
                            diagnostics,
                        );
                        for at in ups {
                            let text = format!(
                                "Transform::Hook {{ at: {}, hook: {} }}",
                                segs(&at),
                                literal(&key)
                            );
                            upgrade.push(Item {
                                at,
                                text,
                                hook: true,
                                fill: false,
                            });
                        }
                    }
                    let downs = places(
                        new,
                        new_op.output.as_ref(),
                        new_shape,
                        operation,
                        diagnostics,
                    );
                    if !downs.is_empty() {
                        let key = hook_method(
                            models,
                            current,
                            methods,
                            step,
                            &format!("downgrade_{name}"),
                            &format!(
                                "`reshape {}`: a response's value, as this version's clients read it.",
                                old_shape.name()
                            ),
                            (step + 1, new_shape),
                            (step, old_shape),
                            *is_async,
                            operation,
                            diagnostics,
                        );
                        for at in downs {
                            let text = format!(
                                "Transform::Hook {{ at: {}, hook: {} }}",
                                segs(&at),
                                literal(&key)
                            );
                            downgrade.push(Item {
                                at,
                                text,
                                hook: true,
                                fill: false,
                            });
                        }
                    }
                    inside_error(new_shape, "a reshaped structure", diagnostics);
                }
                Hook::Retype {
                    by: RetypeBy::Conversion,
                    ..
                } => {
                    diagnostics.push(
                        operation,
                        format!(
                            "a `{kind}` step without `by hook` needs a declared `conversion`, which is not generated yet; add `by hook` to the step"
                        ),
                    );
                    refusal = Some("a conversion is not generated yet");
                }
                Hook::Retype {
                    old: old_shape,
                    new: new_shape,
                    member,
                    from,
                    by: RetypeBy::Hook,
                } => {
                    // A member the same migration renamed had its old name
                    // in the older version.
                    let was = if from.is_empty() { member } else { from };
                    let (Some(old_member), Some(new_member)) = (
                        member_of(old, old_shape, was),
                        member_of(new, new_shape, member),
                    ) else {
                        let text = format!("retype {}.{member} by hook", new_shape.name());
                        match member_of(old, old_shape, was) {
                            None => unresolved(
                                (old_shape, new_shape),
                                at,
                                &old_shape.with_member(was),
                                version,
                                &text,
                                diagnostics,
                                orphans,
                            ),
                            Some(_) => unresolved(
                                (old_shape, new_shape),
                                at,
                                &new_shape.with_member(member),
                                next,
                                &text,
                                diagnostics,
                                orphans,
                            ),
                        }
                        continue;
                    };
                    if crate::types::codec(old, old_member).is_some()
                        || crate::types::codec(new, new_member).is_some()
                    {
                        diagnostics.push(
                            &new_shape.with_member(member),
                            "a retyped member with a wire encoding of its own (a timestamp, blob or sparse collection) is not converted by a hook yet",
                        );
                        continue;
                    }
                    let name = format!("{}_{}", function(old_shape.name()), function(member));
                    let doc = format!("`retype {}.{member}`", old_shape.name());
                    let ups = places(
                        old,
                        old_op.input.as_ref(),
                        old_shape,
                        operation,
                        diagnostics,
                    );
                    if !ups.is_empty() {
                        let key = hook_method(
                            models,
                            current,
                            methods,
                            step,
                            &format!("upgrade_{name}"),
                            &format!(
                                "{doc}: an older request's value, as the next version reads it."
                            ),
                            (step, &old_member.target),
                            (step + 1, &new_member.target),
                            *is_async,
                            operation,
                            diagnostics,
                        );
                        for mut at in ups {
                            at.push(Step::Field(old_member.name.clone()));
                            let text = format!(
                                "Transform::Hook {{ at: {}, hook: {} }}",
                                segs(&at),
                                literal(&key)
                            );
                            upgrade.push(Item {
                                at,
                                text,
                                hook: true,
                                fill: false,
                            });
                        }
                    }
                    let downs = places(
                        new,
                        new_op.output.as_ref(),
                        new_shape,
                        operation,
                        diagnostics,
                    );
                    if !downs.is_empty() {
                        let key = hook_method(
                            models,
                            current,
                            methods,
                            step,
                            &format!("downgrade_{name}"),
                            &format!(
                                "{doc}: a response's value, as this version's clients read it."
                            ),
                            (step + 1, &new_member.target),
                            (step, &old_member.target),
                            *is_async,
                            operation,
                            diagnostics,
                        );
                        for mut at in downs {
                            at.push(Step::Field(new_member.name.clone()));
                            let text = format!(
                                "Transform::Hook {{ at: {}, hook: {} }}",
                                segs(&at),
                                literal(&key)
                            );
                            downgrade.push(Item {
                                at,
                                text,
                                hook: true,
                                fill: false,
                            });
                        }
                    }
                    inside_error(new_shape, "a retyped member", diagnostics);
                }
                // The compiler refuses a hooked requirement that a `rename`
                // or `retype` of the same migration also names: the fill
                // runs first and writes the next version's value, which
                // another step on the member would read as the older one.
                Hook::Require {
                    old: old_shape,
                    new: new_shape,
                    member,
                    ..
                } => {
                    let Some(new_member) = member_of(new, new_shape, member) else {
                        unresolved(
                            (old_shape, new_shape),
                            at,
                            &new_shape.with_member(member),
                            next,
                            &format!("require {}.{member} by hook", new_shape.name()),
                            diagnostics,
                            orphans,
                        );
                        continue;
                    };
                    if crate::types::codec(new, new_member).is_some() {
                        diagnostics.push(
                            &new_shape.with_member(member),
                            "a member with a wire encoding of its own (a timestamp, blob or sparse collection) is not filled by a hook yet",
                        );
                        continue;
                    }
                    let ups = places(
                        old,
                        old_op.input.as_ref(),
                        old_shape,
                        operation,
                        diagnostics,
                    );
                    if !ups.is_empty() {
                        let key = hook_method(
                            models,
                            current,
                            methods,
                            step,
                            &format!(
                                "require_{}_{}",
                                function(old_shape.name()),
                                function(member)
                            ),
                            &format!(
                                "`require {}.{member} by hook`: the value an older request could not send, from the rest of it.",
                                old_shape.name()
                            ),
                            (step, old_shape),
                            (step + 1, &new_member.target),
                            *is_async,
                            operation,
                            diagnostics,
                        );
                        for at in ups {
                            let text = format!(
                                "Transform::Fill {{ at: {}, member: {}, hook: {} }}",
                                segs(&at),
                                literal(&new_member.name),
                                literal(&key)
                            );
                            upgrade.push(Item {
                                at,
                                text,
                                hook: false,
                                fill: true,
                            });
                        }
                    }
                }
                Hook::RemoveOperation { .. } => {}
            },
            _ => {}
        }
    }
    for (shape, mut tags) in union_tags {
        tags.sort();
        tags.dedup();
        if tags.windows(2).any(|pair| pair[0].0 == pair[1].0) {
            diagnostics.push(
                shape,
                format!("the migration from API version {version} maps one stream union tag to multiple older tags"),
            );
            continue;
        }
        let table: Vec<String> = tags
            .iter()
            .map(|(from, to)| format!("({}, {})", literal(from), literal(to)))
            .collect();
        for at in places(new, new_op.output.as_ref(), shape, operation, diagnostics) {
            downgrade.push(Item {
                text: format!(
                    "Transform::MapVariant {{ at: {}, tags: &[{}] }}",
                    segs(&at),
                    table.join(", ")
                ),
                at,
                hook: false,
                fill: false,
            });
        }
    }
    for ((up, shape), mut values) in maps {
        values.sort();
        values.dedup();
        // The compiler refuses steps that send one value two ways; only an
        // edited IR gets here.
        if let Some(pair) = values.windows(2).find(|pair| pair[0].0 == pair[1].0) {
            diagnostics.push(
                shape,
                format!(
                    "the migration from API version {version} maps {} value `{}` of {} both to `{}` and to `{}`; {} is not converted across it",
                    if up { "the older" } else { "the newer" },
                    pair[0].0,
                    shape.name(),
                    pair[0].1,
                    pair[1].1,
                    operation.name()
                ),
            );
            continue;
        }
        let table: Vec<String> = values
            .iter()
            .map(|(from, to)| format!("({}, {})", literal(from), literal(to)))
            .collect();
        let (service, root, items) = if up {
            (old, old_op.input.as_ref(), &mut upgrade)
        } else {
            (new, new_op.output.as_ref(), &mut downgrade)
        };
        for at in places(service, root, shape, operation, diagnostics) {
            let text = format!(
                "Transform::Map {{ at: {}, values: &[{}] }}",
                segs(&at),
                table.join(", ")
            );
            items.push(Item {
                at,
                text,
                hook: false,
                fill: false,
            });
        }
    }
    if let Some(reason) = refusal {
        return refused(reason);
    }
    ConversionPlan {
        empty: upgrade.is_empty() && downgrade.is_empty() && errors.is_empty(),
        code: format!(
            "Conversion {{ upgrade: &[{}], downgrade: &[{}], errors: &[{}], refused: None }}",
            ordered(upgrade),
            ordered(downgrade),
            errors.join(", ")
        ),
    }
}

/// The transforms in the order they run. A `reshape` or `retype` hook owns
/// everything inside its place, so what it covers is dropped. Fills run
/// first, outermost first, on the value as it arrived; then the rest,
/// deepest places first, so renaming a member never moves a place still
/// to be converted.
fn ordered(mut items: Vec<Item>) -> String {
    let hooks: Vec<Vec<Step>> = items
        .iter()
        .filter(|item| item.hook)
        .map(|item| item.at.clone())
        .collect();
    items.retain(|item| {
        !hooks
            .iter()
            .any(|at| item.at.starts_with(at) && (item.at.len() > at.len() || !item.hook))
    });
    items.sort_by_key(|item| {
        let depth = item.at.len() as isize;
        if item.fill { (0, depth) } else { (1, -depth) }
    });
    items
        .into_iter()
        .map(|item| item.text)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Member `name` of structure `shape`.
fn member_of<'s>(
    service: &'s Service,
    shape: &ShapeId,
    name: &str,
) -> Option<&'s crucible_ir::ir::Member> {
    match service.shape(shape)? {
        Shape::Structure(structure) | Shape::Union(structure) => structure.member(name),
        _ => None,
    }
}

fn refused(reason: &str) -> ConversionPlan {
    ConversionPlan {
        empty: false,
        code: format!(
            "Conversion {{ upgrade: &[], downgrade: &[], errors: &[], refused: Some({}) }}",
            literal(reason)
        ),
    }
}
