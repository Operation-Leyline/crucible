use std::collections::{BTreeMap, BTreeSet};

use crucible_ir::ShapeId;
use crucible_ir::ir::{Operation, Paginated, Service, Shape};
use serde_json::Value as Json;

use super::{
    ANY, At, Context, Cover, ENUM_VALUE, ERROR, MOVED, MOVED_ONLY, NARROW, PAGINATION, REBINDING,
    REMOVED, REMOVED_VALUE, RENAME, REQUIRE, RETYPE, ROUTE, Target, capitalized, dotted, error,
    is_date, operation,
};
use crate::ast::{Dotted, Key, RequireHow, StepKind, Value};
use crate::diagnostic::Diagnostic;
use crate::literal::{duplicate_keys, resolve_enum_symbols};

impl<'a> Context<'a> {
    /// Validate literals as well as the structural change, collecting every
    /// problem with a default before it reaches the runtime version pipeline.
    pub(super) fn checked_step(&self, step: &StepKind) -> Result<Vec<Cover>, Vec<Diagnostic>> {
        let covers = self.step(step).map_err(|diagnostic| vec![diagnostic])?;
        if let StepKind::Require {
            path,
            how: RequireHow::Default(value),
        } = step
            && let Some(target) = self.resolve(self.new, path)
            && let Some(Shape::Structure(owner)) = self.new.shapes.get(&target.shape)
            && let Some(member) = target.member.as_ref().and_then(|name| owner.member(name))
        {
            let (default, collisions) = self.require_default(&target, value);
            if !collisions.is_empty() {
                return Err(collisions
                    .into_iter()
                    .map(|problem| error(value.span(), problem))
                    .collect());
            }
            // `require` makes the member required, and a required member is
            // never null: not even a document, whose null is a value only
            // where the member is optional (as nested defaults are checked).
            if default.is_null() {
                return Err(vec![error(
                    value.span(),
                    format!(
                        "the migration default for `{}` must not be null: `require` makes it required",
                        member.name
                    ),
                )]);
            }
            let problems: Vec<_> = crucible_ir::validate::value(
                &self.new.shapes,
                &format!("the migration default for `{}`", member.name),
                &member.target,
                &member.constraints,
                &default,
            )
            .into_iter()
            .map(|message| error(value.span(), message))
            .collect();
            if !problems.is_empty() {
                return Err(problems);
            }
        }
        Ok(covers)
    }

    pub(super) fn require_default(&self, target: &Target, value: &Value) -> (Json, Vec<String>) {
        // Enum symbols, at any depth, become their wire values, as in a
        // member's default: validation and the runtime conversion must see
        // the same value.
        let mut default = json(value);
        // The plain conversion keeps a key's last value, so a key given
        // twice (`{ RED: "x", "RED": "y" }`) would drop one unseen; a
        // member's default refuses it while converting.
        let mut problems = duplicate_keys(value);
        if let Some(Shape::Structure(owner)) = self.new.shapes.get(&target.shape)
            && let Some(member) = target.member.as_ref().and_then(|name| owner.member(name))
        {
            problems.extend(resolve_enum_symbols(
                &self.new.shapes,
                &member.target,
                value,
                &mut default,
            ));
        }
        (default, problems)
    }

    /// Checks one step against the two models and returns what it covers.
    fn step(&self, step: &StepKind) -> Result<Vec<Cover>, Diagnostic> {
        match step {
            StepKind::Rename { path, to } => {
                let (old, new) = self.both(path)?;
                let (Some(from), Some(_)) = (&old.member, &new.member) else {
                    return Err(error(
                        path.span,
                        "`rename` names a member: `Shape.member -> newName`".into(),
                    ));
                };
                if !self.has_member(self.old, &old.shape, from) {
                    return Err(error(
                        path.span,
                        format!(
                            "`{from}` is not a member of {} in {}",
                            old.shape.name(),
                            self.older
                        ),
                    ));
                }
                if self.has_member(self.new, &new.shape, from) {
                    return Err(error(
                        path.span,
                        format!(
                            "`{from}` is still a member of {} in {}; nothing was renamed",
                            new.shape.name(),
                            self.newer
                        ),
                    ));
                }
                if !self.has_member(self.new, &new.shape, &to.name) {
                    return Err(error(
                        to.span,
                        format!("{} has no member `{}`", new.shape.name(), to.name),
                    ));
                }
                let mut covers = vec![
                    Cover::exact(old.shape.with_member(from), RENAME),
                    Cover::exact(new.shape.with_member(&to.name), RENAME),
                ];
                // A string value and an integer one differ in their JSON
                // type, whatever their text: that is a retype, which a
                // rename does not convert.
                let kind = |service: &Service, shape: &ShapeId| match service.shapes.get(shape) {
                    Some(Shape::Enum(_)) => Some("an enum"),
                    Some(Shape::IntEnum(_)) => Some("an integer enum"),
                    _ => None,
                };
                if let (Some(before), Some(after)) =
                    (kind(self.old, &old.shape), kind(self.new, &new.shape))
                    && before != after
                {
                    return Err(error(
                        path.span,
                        format!(
                            "{} is {before} in {} and {after} now, so its values change JSON type; a `rename` cannot convert that",
                            new.shape.name(),
                            self.older
                        ),
                    ));
                }
                // An enum value renamed: the checker sees the enum lose one
                // value and gain another, which the rename declares. The
                // server maps a string enum's wire value both ways; an
                // intEnum's number is its wire value, which is not mapped.
                let number = |service: &Service, shape: &ShapeId, name: &str| match service
                    .shapes
                    .get(shape)
                {
                    Some(Shape::IntEnum(e)) => e
                        .values
                        .iter()
                        .find(|value| value.name == name)
                        .map(|value| value.value),
                    _ => None,
                };
                if let (Some(before), Some(after)) = (
                    number(self.old, &old.shape, from),
                    number(self.new, &new.shape, &to.name),
                ) && before != after
                {
                    return Err(error(
                        path.span,
                        format!(
                            "renaming the intEnum value `{from}` to `{}` changes its number from {before} to {after}, which older clients send; keep it {before}",
                            to.name
                        ),
                    ));
                }
                let is_enum = |service: &Service, shape: &ShapeId| {
                    matches!(
                        service.shapes.get(shape),
                        Some(Shape::Enum(_) | Shape::IntEnum(_))
                    )
                };
                if is_enum(self.old, &old.shape) && is_enum(self.new, &new.shape) {
                    if let Some(problem) = self.enum_problem(path.span) {
                        return Err(problem);
                    }
                    // The enum's own finding is this migration's when its
                    // steps explain every value that changed on the wire.
                    if !self.unexplained.contains_key(&new.shape) {
                        covers.push(Cover::exact(old.shape.clone(), ENUM_VALUE));
                        covers.push(Cover::exact(new.shape.clone(), ENUM_VALUE));
                    }
                }
                Ok(covers)
            }
            StepKind::Require { path, how } => {
                let (old, new) = self.both(path)?;
                let Some(member) = &new.member else {
                    return Err(error(
                        path.span,
                        "`require` names a member: `Operation.input.member`".into(),
                    ));
                };
                if let Some(to) = self.renamed(&old.shape, member) {
                    return Err(error(
                        path.span,
                        format!(
                            "`{member}` is renamed to `{to}` in this migration; `require` names the member as it is now, `{to}`"
                        ),
                    ));
                }
                // A member renamed in this migration had its old name in the
                // baseline: `rename S.a -> b` with `require S.b default v`.
                let was = self.old_name(&new.shape, member);
                if was != member && matches!(how, RequireHow::Hook(_)) {
                    return Err(error(
                        path.span,
                        format!(
                            "`{member}` is renamed from `{was}` in this migration, which a hooked requirement cannot follow yet; declare `require .. default`"
                        ),
                    ));
                }
                // The hook fills the member with the next version's value
                // before the other conversions run, so a retype would
                // convert a value that is already converted.
                if matches!(how, RequireHow::Hook(_))
                    && self.retyped.contains(&(new.shape.clone(), member.clone()))
                {
                    return Err(error(
                        path.span,
                        format!(
                            "`{}.{member}` is both required by hook and retyped in this migration; declare one step for it",
                            new.shape.name()
                        ),
                    ));
                }
                let optional = |service: &Service, shape: &ShapeId, name: &str| match service
                    .shapes
                    .get(shape)
                {
                    Some(Shape::Structure(s)) => s.member(name).map(|m| m.optional_on_server()),
                    _ => None,
                };
                match (
                    optional(self.old, &old.shape, was),
                    optional(self.new, &new.shape, member),
                ) {
                    (Some(true), Some(false)) => Ok(vec![
                        Cover::exact(old.shape.with_member(was), REQUIRE),
                        Cover::exact(new.shape.with_member(member), REQUIRE),
                    ]),
                    (None, _) => Err(error(
                        path.span,
                        format!(
                            "{} has no member `{member}` here; a member added since needs no step: give it a default, or except its finding in the manifest",
                            capitalized(&self.older)
                        ),
                    )),
                    (_, None) => Err(error(
                        path.span,
                        format!("`{member}` is not a member here in {}", self.newer),
                    )),
                    _ => Err(error(
                        path.span,
                        format!(
                            "`{member}` did not become required between {} and {}",
                            self.older, self.newer
                        ),
                    )),
                }
            }
            StepKind::Add {
                path,
                name,
                downgrade,
                mapping,
            } => match name {
                // `add Op.errors NewError downgrade OldError { .. }`
                Some(error_name) => {
                    let op_name = path.parts.first().map_or("", |p| p.name.as_str());
                    let (Some(old_op), Some(new_op)) =
                        (operation(self.old, op_name), operation(self.new, op_name))
                    else {
                        return Err(error(
                            path.span,
                            format!("`{op_name}` is not an operation in both releases"),
                        ));
                    };
                    let added = self.id(&error_name.name);
                    let errors =
                        |op: &Operation| op.errors.iter().any(|e| e.name() == added.name());
                    if errors(old_op) || !errors(new_op) {
                        return Err(error(
                            error_name.span,
                            format!(
                                "{} was not added to {op_name}'s errors between {} and {}",
                                error_name.name, self.older, self.newer
                            ),
                        ));
                    }
                    let Some(older) = old_op.errors.iter().find(|e| e.name() == downgrade.name)
                    else {
                        return Err(error(
                            downgrade.span,
                            format!(
                                "{op_name} had no error {} in {}",
                                downgrade.name, self.older
                            ),
                        ));
                    };
                    // Older clients get the downgrade error built from the
                    // new one's members: it needs every member it requires.
                    let newer = new_op.errors.iter().find(|e| e.name() == added.name());
                    let stream =
                        old_op.response_mode == crucible_ir::ir::ResponseMode::ServerStream;
                    if let (Some(Shape::Structure(older)), Some(Shape::Structure(newer))) = (
                        self.old.shapes.get(older),
                        newer.and_then(|id| self.new.shapes.get(id)),
                    ) {
                        for (to, from) in mapping {
                            if stream
                                && let (Some(target), Some(source)) =
                                    (older.member(&to.name), newer.member(&from.name))
                                && !crucible_policy::output_member_compatible(
                                    (self.old, target),
                                    (self.new, source),
                                )
                            {
                                return Err(error(
                                    from.span,
                                    format!(
                                        "`{}` on {} cannot supply the older stream error member `{}` on {}",
                                        from.name, error_name.name, to.name, downgrade.name
                                    ),
                                ));
                            }
                            if let (Some(target), Some(source)) =
                                (older.member(&to.name), newer.member(&from.name))
                                && target.required
                                && target.default.is_none()
                                && !(source.required || source.default.is_some())
                            {
                                return Err(error(
                                    from.span,
                                    format!(
                                        "`{}` is optional on {}, but {} requires `{}`",
                                        from.name, error_name.name, downgrade.name, to.name
                                    ),
                                ));
                            }
                            if older.member(&to.name).is_none() {
                                return Err(error(
                                    to.span,
                                    format!("{} has no member `{}`", downgrade.name, to.name),
                                ));
                            }
                            if newer.member(&from.name).is_none() {
                                return Err(error(
                                    from.span,
                                    format!("{} has no member `{}`", error_name.name, from.name),
                                ));
                            }
                        }
                        let unfilled: Vec<&str> = older
                            .members
                            .iter()
                            .filter(|member| member.required && member.default.is_none())
                            .filter(|member| !mapping.iter().any(|(to, _)| to.name == member.name))
                            .map(|member| member.name.as_str())
                            .collect();
                        if !unfilled.is_empty() {
                            return Err(error(
                                downgrade.span,
                                format!(
                                    "{} requires `{}`, which this step does not fill from {}",
                                    downgrade.name,
                                    unfilled.join("`, `"),
                                    error_name.name
                                ),
                            ));
                        }
                    }
                    if stream {
                        Ok(vec![
                            Cover::exact(
                                old_op.id.with_member(&error_name.name),
                                &["compatibility.error"],
                            ),
                            Cover::exact(old_op.id.clone(), &["compatibility.sdk"]),
                            Cover::within(added, &["compatibility.sdk"]),
                        ])
                    } else {
                        Ok(vec![
                            Cover::exact(old_op.id.clone(), ERROR),
                            Cover::exact(new_op.id.clone(), ERROR),
                            Cover::within(added, ERROR),
                        ])
                    }
                }
                // `add Enum.VALUE downgrade OLD`
                None => {
                    let (old, new) = self.both(path)?;
                    let Some(value) = &new.member else {
                        return Err(error(path.span, "`add` names an enum value, `Enum.VALUE`, or an error, `Operation.errors Error`".into()));
                    };
                    if self.has_member(self.old, &old.shape, value)
                        || !self.has_member(self.new, &new.shape, value)
                    {
                        return Err(error(
                            path.span,
                            format!("{} did not gain the value {value}", new.shape.name()),
                        ));
                    }
                    if !self.has_member(self.old, &old.shape, &downgrade.name) {
                        return Err(error(
                            downgrade.span,
                            format!(
                                "{} had no value {} in {}",
                                old.shape.name(),
                                downgrade.name,
                                self.older
                            ),
                        ));
                    }
                    if let (Some(Shape::Union(older)), Some(Shape::Union(newer))) =
                        (self.old.shape(&old.shape), self.new.shape(&new.shape))
                        && let (Some(target), Some(source)) =
                            (older.member(&downgrade.name), newer.member(value))
                        && !crucible_policy::output_member_compatible(
                            (self.old, target),
                            (self.new, source),
                        )
                    {
                        return Err(error(
                            downgrade.span,
                            format!(
                                "union variant `{value}` cannot supply the older variant `{}`",
                                downgrade.name
                            ),
                        ));
                    }
                    if let Some(problem) = self.enum_problem(path.span) {
                        return Err(problem);
                    }
                    let mut covers = vec![Cover::exact(new.shape.with_member(value), ENUM_VALUE)];
                    // As for a rename: the enum's own finding only when the
                    // steps explain its whole change.
                    if !self.unexplained.contains_key(&new.shape) {
                        covers.push(Cover::exact(old.shape.clone(), ENUM_VALUE));
                    }
                    Ok(covers)
                }
            },
            StepKind::Move {
                operation: name,
                method,
                uri,
            } => {
                let (Some(old_op), Some(new_op)) = (
                    operation(self.old, &name.name),
                    operation(self.new, &name.name),
                ) else {
                    return Err(error(
                        name.span,
                        format!("`{}` is not an operation in both releases", name.name),
                    ));
                };
                if old_op.method != method.name || old_op.uri.to_string() != uri.value {
                    return Err(error(
                        uri.span,
                        format!(
                            "{} was `{} \"{}\"` in {}",
                            name.name, old_op.method, old_op.uri, self.older
                        ),
                    ));
                }
                if new_op.method == old_op.method && new_op.uri == old_op.uri {
                    return Err(error(name.span, format!("{} did not move", name.name)));
                }
                Ok(vec![Cover::exact(old_op.id.clone(), ROUTE)])
            }
            StepKind::Reshape {
                path,
                members,
                into,
                ..
            } => {
                let (old, new) = self.both(path)?;
                if old.member.is_some() {
                    return Err(error(
                        path.span,
                        "`reshape` names a structure: `Shape { a, b } -> c`".into(),
                    ));
                }
                for member in members {
                    if !self.has_member(self.old, &old.shape, &member.name) {
                        return Err(error(
                            member.span,
                            format!(
                                "`{}` is not a member of {} in {}",
                                member.name,
                                old.shape.name(),
                                self.older
                            ),
                        ));
                    }
                }
                if !self.has_member(self.new, &new.shape, &into.name) {
                    return Err(error(
                        into.span,
                        format!("{} has no member `{}`", new.shape.name(), into.name),
                    ));
                }
                Ok(vec![
                    Cover::within(old.shape, ANY),
                    Cover::within(new.shape, ANY),
                ])
            }
            StepKind::RemoveOperation(name) => {
                let Some(old_op) = operation(self.old, &name.name) else {
                    return Err(error(
                        name.span,
                        format!(
                            "{} has no operation `{}`",
                            capitalized(&self.older),
                            name.name
                        ),
                    ));
                };
                if operation(self.new, &name.name).is_some() {
                    return Err(error(
                        name.span,
                        format!("`{}` is still an operation in {}", name.name, self.newer),
                    ));
                }
                let mut covers = vec![Cover::exact(old_op.id.clone(), ANY)];
                covers.extend(
                    old_op
                        .input
                        .iter()
                        .chain(&old_op.output)
                        .cloned()
                        .map(|io| Cover::within(io, ANY)),
                );
                // Errors only the removed operation used go with it.
                covers.extend(
                    old_op
                        .errors
                        .iter()
                        .filter(|error| !self.new.shapes.contains_key(*error))
                        .cloned()
                        .map(|error| Cover::within(error, ANY)),
                );
                Ok(covers)
            }
            StepKind::Retype { path, to, hook } => {
                let (old, new) = self.both(path)?;
                let Some(member) = &new.member else {
                    return Err(error(
                        path.span,
                        "`retype` names a member: `Shape.member -> Type`".into(),
                    ));
                };
                if let Some(to) = self.renamed(&old.shape, member) {
                    return Err(error(
                        path.span,
                        format!(
                            "`{member}` is renamed to `{to}` in this migration; `retype` names the member as it is now, `{to}`"
                        ),
                    ));
                }
                let was = self.old_name(&new.shape, member);
                let target = |service: &Service, shape: &ShapeId, name: &str| match service
                    .shapes
                    .get(shape)
                {
                    Some(Shape::Structure(s)) | Some(Shape::Union(s)) => {
                        s.member(name).map(|m| m.target.clone())
                    }
                    _ => None,
                };
                // A built-in is written `string` and lowered to `crucible.api#String`.
                let named = |id: &ShapeId| {
                    id.name() == to.name
                        || (id.is_prelude() && id.name().eq_ignore_ascii_case(&to.name))
                };
                match (
                    target(self.old, &old.shape, was),
                    target(self.new, &new.shape, member),
                ) {
                    (Some(left), Some(now)) if named(&now) && left != now => {
                        let older = old.shape.with_member(was);
                        let newer = new.shape.with_member(member);
                        let at = if hook.is_some() {
                            At::HookedRetype {
                                old: older,
                                new: newer.clone(),
                            }
                        } else {
                            At::Exact(older)
                        };
                        let mut covers = vec![
                            Cover { at, rules: RETYPE },
                            Cover::exact(newer, RETYPE),
                            // The checker reports the change on the type it left.
                            Cover::exact(left, RETYPE),
                        ];
                        covers.extend(self.rebinding_covers(&old.shape, &new.shape, member, was));
                        Ok(covers)
                    }
                    (Some(_), Some(now)) if !named(&now) => Err(error(
                        to.span,
                        format!("`{member}` is a {} now, not a {}", now.name(), to.name),
                    )),
                    (Some(_), Some(_)) => Err(error(
                        path.span,
                        format!("`{member}` already had this type in {}", self.older),
                    )),
                    _ => Err(error(
                        path.span,
                        format!("`{member}` is not a member in both releases"),
                    )),
                }
            }
            StepKind::RemoveRole(name) => {
                let Some(role) = self.old.role(&name.name) else {
                    return Err(error(
                        name.span,
                        format!("{} has no role `{}`", capitalized(&self.older), name.name),
                    ));
                };
                if let Some(now) = self.new.roles.iter().find(|r| r.value == role.value) {
                    return Err(error(
                        name.span,
                        format!(
                            "{:?} still names the role `{}` in {}; nothing was removed",
                            role.value, now.symbol, self.newer
                        ),
                    ));
                }
                // The value's bindings go, and the constant with the
                // symbol when it went too. A symbol kept under another
                // value is a constant that now asks for something else,
                // which the step does not declare.
                let rules = if self.new.role(&name.name).is_some() {
                    REMOVED_VALUE
                } else {
                    REMOVED
                };
                Ok(vec![Cover::exact(
                    crucible_policy::role_id(self.old, &name.name),
                    rules,
                )])
            }
            StepKind::RemoveScope(name) => {
                let Some(scope) = self.old.scope(&name.name) else {
                    return Err(error(
                        name.span,
                        format!("{} has no scope `{}`", capitalized(&self.older), name.name),
                    ));
                };
                if let Some(now) = self.new.role_scopes.iter().find(|s| s.value == scope.value) {
                    return Err(error(
                        name.span,
                        format!(
                            "{:?} still names the scope `{}` in {}; nothing was removed",
                            scope.value, now.symbol, self.newer
                        ),
                    ));
                }
                let rules = if self.new.scope(&name.name).is_some() {
                    REMOVED_VALUE
                } else {
                    REMOVED
                };
                Ok(vec![Cover::exact(
                    crucible_policy::role_id(self.old, &name.name),
                    rules,
                )])
            }
            StepKind::NarrowRole(name) => {
                let Some(role) = self.old.role(&name.name) else {
                    return Err(error(
                        name.span,
                        format!("{} has no role `{}`", capitalized(&self.older), name.name),
                    ));
                };
                if !self.new.roles.iter().any(|r| r.value == role.value) {
                    return Err(error(
                        name.span,
                        format!(
                            "{:?} names no role in {}; declare `remove role {}`",
                            role.value, self.newer, name.name
                        ),
                    ));
                }
                if !crucible_policy::role_narrowed(self.old, self.new, &name.name) {
                    return Err(error(
                        name.span,
                        format!(
                            "`{}` grants what it granted, at the same scopes, to the same holders in {}; nothing was narrowed",
                            name.name, self.newer
                        ),
                    ));
                }
                Ok(vec![Cover::exact(
                    crucible_policy::role_id(self.old, &name.name),
                    NARROW,
                )])
            }
            StepKind::Behavior(path) => {
                let name = path.parts.first().map_or("", |p| p.name.as_str());
                if operation(self.new, name).is_none() {
                    return Err(error(path.span, format!("`{name}` is not an operation")));
                }
                Ok(Vec::new())
            }
            StepKind::Sunset(date) => {
                if !is_date(&date.value) {
                    return Err(error(
                        date.span,
                        "a sunset date is written YYYY-MM-DD".into(),
                    ));
                }
                Ok(Vec::new())
            }
        }
    }

    /// What a retype changes in where its member travels: a payload's kind
    /// and media type follow its target, and a member retyped between a
    /// body member and the payload moves. The projection restores the
    /// release's binding for a retyped member (decision 72), so the step
    /// declares an operation's binding finding when the members this
    /// migration retypes explain its whole change, and the member's move.
    fn rebinding_covers(
        &self,
        old: &ShapeId,
        new: &ShapeId,
        member: &str,
        was: &str,
    ) -> Vec<Cover> {
        // Every member of the structure this migration retypes, by its
        // name in each release: one operation's change may be several's.
        let retyped: Vec<(&str, &str)> = self
            .retyped
            .iter()
            .filter(|(shape, _)| shape == new)
            .map(|(_, name)| (self.old_name(new, name), name.as_str()))
            .collect();
        // A message's payload and header encodings, without what the
        // retyped members bring to them.
        let rest = |bindings: &crucible_ir::ir::Bindings, names: &[&str]| {
            let payload = bindings
                .payload
                .as_ref()
                .filter(|payload| !names.contains(&payload.member.as_str()))
                .cloned();
            let encodings: BTreeMap<String, _> = bindings
                .header_encodings
                .iter()
                .filter(|(name, _)| !names.contains(&name.as_str()))
                .map(|(name, encoding)| (name.clone(), *encoding))
                .collect();
            (payload, encodings)
        };
        let older: Vec<&str> = retyped.iter().map(|(older, _)| *older).collect();
        let newer: Vec<&str> = retyped.iter().map(|(_, newer)| *newer).collect();
        let is_payload = |bindings: &crucible_ir::ir::Bindings, name: &str| {
            bindings
                .payload
                .as_ref()
                .is_some_and(|payload| payload.member == name)
        };
        let mut covers = Vec::new();
        for old_op in &self.old.operations {
            let Some(new_op) = self.new.operations.iter().find(|op| op.id == old_op.id) else {
                continue;
            };
            for (then, now, bindings) in [
                (
                    &old_op.input,
                    &new_op.input,
                    (&old_op.request, &new_op.request),
                ),
                (
                    &old_op.output,
                    &new_op.output,
                    (&old_op.response, &new_op.response),
                ),
            ] {
                if then.as_ref() != Some(old) || now.as_ref() != Some(new) {
                    continue;
                }
                let (before, after) = bindings;
                let changed = before.payload != after.payload
                    || before.header_encodings != after.header_encodings;
                if changed && rest(before, &older) == rest(after, &newer) {
                    covers.push(Cover::exact(old_op.id.clone(), REBINDING));
                }
                if is_payload(before, was) != is_payload(after, member) {
                    // The checker sees one member gone and one added: the
                    // move declares that, but not a requiredness or default
                    // that changed with it, which the added one's finding
                    // carries.
                    let kept = self.same_requiredness(old, was, new, member);
                    let rules = if kept { MOVED } else { MOVED_ONLY };
                    covers.push(Cover::exact(old.with_member(was), rules));
                    covers.push(Cover::exact(new.with_member(member), rules));
                }
            }
        }
        covers
    }

    /// Whether `old.was` in the baseline and `new.member` now are optional
    /// alike, with the same default.
    fn same_requiredness(&self, old: &ShapeId, was: &str, new: &ShapeId, member: &str) -> bool {
        let find =
            |service: &'a Service, shape: &ShapeId, name: &str| match service.shapes.get(shape) {
                Some(Shape::Structure(s) | Shape::Union(s)) => s.member(name),
                _ => None,
            };
        match (find(self.old, old, was), find(self.new, new, member)) {
            (Some(before), Some(after)) => {
                before.optional_on_server() == after.optional_on_server()
                    && before.default == after.default
            }
            _ => false,
        }
    }

    /// Renames that account for a paginated operation's whole pagination
    /// change declare it: renaming the input token (or the output token,
    /// items or page size) changes the contract, and the rename step is
    /// what converts the member for older callers. A change the renames do
    /// not explain stays undeclared.
    pub(super) fn pagination_covers(&self) -> Vec<Cover> {
        if self.renames.is_empty() {
            return Vec::new();
        }
        // A pagination path's first segment is a member of the operation's
        // input or output; what follows is below it.
        let renamed = |shape: &Option<ShapeId>, path: &str| -> String {
            let (head, rest) = path
                .split_once('.')
                .map_or((path, None), |(h, r)| (h, Some(r)));
            let head = shape
                .as_ref()
                .and_then(|shape| self.renamed(shape, head))
                .unwrap_or(head);
            rest.map_or_else(|| head.to_owned(), |rest| format!("{head}.{rest}"))
        };
        self.old
            .operations
            .iter()
            .filter_map(|old| {
                let before = old.paginated.as_ref()?;
                let now = self
                    .new
                    .operations
                    .iter()
                    .find(|op| op.id == old.id)?
                    .paginated
                    .as_ref()?;
                let mapped = Paginated {
                    input_token: renamed(&old.input, &before.input_token),
                    output_token: renamed(&old.output, &before.output_token),
                    items: before.items.as_deref().map(|p| renamed(&old.output, p)),
                    page_size: before.page_size.as_deref().map(|p| renamed(&old.input, p)),
                };
                (before != now && &mapped == now).then(|| Cover::exact(old.id.clone(), PAGINATION))
            })
            .collect()
    }

    /// A path resolved in both releases.
    pub(super) fn both(&self, path: &Dotted) -> Result<(Target, Target), Diagnostic> {
        let old = self.resolve(self.old, path).ok_or_else(|| {
            error(
                path.span,
                format!("{} has no `{}`", capitalized(&self.older), dotted(path)),
            )
        })?;
        let new = self.resolve(self.new, path).ok_or_else(|| {
            error(
                path.span,
                format!("{} has no `{}`", capitalized(&self.newer), dotted(path)),
            )
        })?;
        Ok((old, new))
    }
}

/// A literal as JSON, for a `require .. default` value.
/// The guard checks duplicate keys separately. Model lowering also reports
/// invalid numbers and duplicates at their source spans while converting.
fn json(value: &Value) -> Json {
    match value {
        Value::Str(text) => Json::String(text.value.clone()),
        Value::Number(number) => serde_json::from_str(&number.text).unwrap_or(Json::Null),
        Value::Ident(ident) => match ident.name.as_str() {
            "true" => Json::Bool(true),
            "false" => Json::Bool(false),
            "null" => Json::Null,
            name => Json::String(name.to_owned()),
        },
        Value::List(items, _) => Json::Array(items.iter().map(json).collect()),
        Value::Object(fields, _) => Json::Object(
            fields
                .iter()
                .map(|field| {
                    let key = match &field.key {
                        Key::Name(name) => name.name.clone(),
                        Key::Text(text) => text.value.clone(),
                    };
                    (key, json(&field.value))
                })
                .collect(),
        ),
    }
}

/// The operations whose input or output reach `shape` in `service`.
pub(super) fn operations_reaching(service: &Service, shape: &ShapeId) -> Vec<ShapeId> {
    let reaches = |start: &ShapeId| {
        let mut stack = vec![start.clone()];
        let mut seen = BTreeSet::new();
        while let Some(id) = stack.pop() {
            if &id == shape {
                return true;
            }
            if !seen.insert(id.clone()) {
                continue;
            }
            if let Some(found) = service.shapes.get(&id) {
                stack.extend(found.members().into_iter().map(|m| m.target.clone()));
            }
        }
        false
    };
    service
        .operations
        .iter()
        .filter(|op| {
            op.input
                .iter()
                .chain(&op.output)
                .chain(&op.errors)
                .any(&reaches)
        })
        .map(|op| op.id.clone())
        .collect()
}
