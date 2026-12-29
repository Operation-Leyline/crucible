use std::collections::BTreeSet;

use serde_json::Value;

use super::{Checker, PathProblem, Step};
use crate::ir::permissions::Binding;
use crate::ir::{
    Condition, Constraints, Operation, Requirement, ResourcePermissions, Shape, SimpleKind,
};
use crate::shape_id::ShapeId;

impl<'a> Checker<'a> {
    /// The members `path` passes through, from the operation's input. A
    /// list or map is refused anywhere on a binding's path; a condition
    /// may end on one (`has tags`), since it reads presence, not an element.
    pub(super) fn resolve(
        &self,
        op: &Operation,
        path: &[String],
        ends_on_collection: bool,
    ) -> Result<Vec<Step<'a>>, PathProblem> {
        let mut current = op.input.clone().ok_or(PathProblem::NoInput)?;
        let mut steps = Vec::new();
        for (index, segment) in path.iter().enumerate() {
            let (members, arm) = match self.service.shape(&current) {
                Some(Shape::Structure(s)) => (&s.members, false),
                Some(Shape::Union(s)) => (&s.members, true),
                _ => return Err(PathProblem::Scalar(index)),
            };
            let member = members
                .iter()
                .find(|m| &m.name == segment)
                .ok_or(PathProblem::Missing(index))?;
            let last = index + 1 == path.len();
            match self.service.shape(&member.target) {
                Some(Shape::List(_) | Shape::Map(_)) if last && ends_on_collection => {}
                Some(Shape::List(_)) => return Err(PathProblem::Collection(index, "list")),
                Some(Shape::Map(_)) => return Err(PathProblem::Collection(index, "map")),
                _ => {}
            }
            steps.push(Step { member, arm });
            current = member.target.clone();
        }
        Ok(steps)
    }

    fn path_problem(
        &self,
        op: &Operation,
        path: &[String],
        problem: &PathProblem,
        what: &str,
    ) -> (&'static str, String) {
        let text = path.join(".");
        match problem {
            PathProblem::NoInput => (
                "permissions.binding",
                format!("{what} `{text}`, but `{}` has no input", op.name()),
            ),
            PathProblem::Missing(at) => (
                "permissions.binding",
                format!(
                    "{what} `{text}`, but {} has no member `{}`",
                    if *at == 0 {
                        "the input".to_owned()
                    } else {
                        format!("`{}`", path[..*at].join("."))
                    },
                    path[*at]
                ),
            ),
            PathProblem::Collection(at, kind) => (
                "permissions.list-binding",
                format!(
                    "{what} `{text}`, which passes through the {kind} `{}`; a requirement binds one instance, never an element: authorize on a shared parent every element belongs to, or check each element `by handler`",
                    path[..=*at].join(".")
                ),
            ),
            PathProblem::Scalar(at) => (
                "permissions.binding",
                format!(
                    "{what} `{text}`, but `{}` is not a structure or union",
                    path[..*at].join(".")
                ),
            ),
        }
    }

    pub(super) fn bindings(
        &mut self,
        op: &'a Operation,
        index: usize,
        clause: &'a Requirement,
        resource: &ResourcePermissions,
        guaranteed: &BTreeSet<Vec<String>>,
    ) {
        let id = &op.id;
        let at = Some(index);
        let identifiers = &resource.identifiers;
        if clause.bindings.len() != identifiers.len() {
            self.error(
                "permissions.binding",
                id,
                at,
                format!(
                    "`{}` has {} identifiers ({}) and the requirement binds {}; bind each exactly once",
                    clause.resource.name(),
                    identifiers.len(),
                    identifiers.join(", "),
                    clause.bindings.len()
                ),
            );
            return;
        }
        let types = self.facts.resources.get(&clause.resource);
        let last = identifiers.len().saturating_sub(1);
        for (position, (identifier, binding)) in
            identifiers.iter().zip(&clause.bindings).enumerate()
        {
            let path = match binding {
                Binding::All if position == last => continue,
                Binding::All => {
                    self.error(
                        "permissions.binding",
                        id,
                        at,
                        format!(
                            "`*` binds only `{}`'s own identifier, never a parent: there is no cross-tenant wildcard; bind `{identifier}` from the input",
                            clause.resource.name()
                        ),
                    );
                    continue;
                }
                Binding::Member(path) => path,
            };
            let what = format!("`{identifier}` of `{}` is bound to", clause.resource.name());
            let steps = match self.resolve(op, path, false) {
                Ok(steps) => steps,
                Err(problem) => {
                    let (code, mut message) = self.path_problem(op, path, &problem, &what);
                    let collection = self.facts.collection_operations.contains(id)
                        && op.resource.as_ref() == Some(&clause.resource);
                    if matches!(problem, PathProblem::Missing(0)) && position == last && collection
                    {
                        message.push_str(&format!(
                            "; a collection operation has no instance: write `{}(*)` to require it on every instance, or require it on a parent",
                            clause.resource.name()
                        ));
                    }
                    self.error(code, id, at, message);
                    continue;
                }
            };
            // Check 13: every optional member or union arm on the way is
            // made present by the condition.
            for (depth, step) in steps.iter().enumerate() {
                if step.arm || step.member.optional_on_server() {
                    let prefix = path[..=depth].to_vec();
                    if !guaranteed.contains(&prefix) {
                        let prefix = prefix.join(".");
                        self.error(
                            "permissions.unguarded",
                            id,
                            at,
                            format!(
                                "`{}` passes through `{prefix}`, which a request may leave out: add `when has {prefix}`",
                                path.join(".")
                            ),
                        );
                        break;
                    }
                }
            }
            // Check 10: the member is the identifier's own type.
            let (Some(step), Some((_, expected))) =
                (steps.last(), types.and_then(|t| t.get(position)))
            else {
                continue;
            };
            let target = &step.member.target;
            if target != expected {
                let same = match (self.service.shape(target), self.service.shape(expected)) {
                    (Some(Shape::Simple(a)), Some(Shape::Simple(b))) => {
                        a.kind == SimpleKind::String
                            && b.kind == SimpleKind::String
                            && a.constraints == b.constraints
                    }
                    // The prelude `String`, when the model holds no copy:
                    // it has no constraints.
                    (Some(Shape::Simple(a)), None) => {
                        a.kind == SimpleKind::String
                            && a.constraints == Constraints::default()
                            && expected == &ShapeId::prelude("String")
                    }
                    _ => false,
                };
                let message = format!(
                    "{what} `{}`, a `{}`; the identifier is a `{}`",
                    path.join("."),
                    target.name(),
                    expected.name()
                );
                if same {
                    self.warning(
                        "permissions.binding-type",
                        id,
                        at,
                        format!(
                            "{message} with the same constraints; use `{}` so the two cannot drift",
                            expected.name()
                        ),
                    );
                } else {
                    self.error(
                        "permissions.binding",
                        id,
                        at,
                        format!("{message}; bind a member of that type"),
                    );
                }
            }
        }
    }

    pub(super) fn condition(&mut self, op: &'a Operation, index: usize, condition: &Condition) {
        let id = &op.id;
        let at = Some(index);
        match condition {
            Condition::And(parts) | Condition::Or(parts) => {
                for part in parts {
                    self.condition(op, index, part);
                }
            }
            Condition::Not(inner) => self.condition(op, index, inner),
            Condition::Has(path) => {
                let Some(steps) = self.condition_path(op, index, path) else {
                    return;
                };
                if steps
                    .iter()
                    .all(|s| !s.arm && !s.member.optional_on_server())
                {
                    self.warning(
                        "permissions.always-true",
                        id,
                        at,
                        format!(
                            "`has {}` is always true: every member on the way is required",
                            path.join(".")
                        ),
                    );
                }
            }
            Condition::Equals(path, value) => {
                if let Some(steps) = self.condition_path(op, index, path) {
                    self.compared(op, index, path, &steps, std::slice::from_ref(value));
                }
            }
            Condition::In(path, values) => {
                if values.is_empty() {
                    self.error(
                        "permissions.condition",
                        id,
                        at,
                        format!("`{} in []` is never true", path.join(".")),
                    );
                }
                if let Some(steps) = self.condition_path(op, index, path) {
                    self.compared(op, index, path, &steps, values);
                }
            }
        }
    }

    fn condition_path(
        &mut self,
        op: &'a Operation,
        index: usize,
        path: &[String],
    ) -> Option<Vec<Step<'a>>> {
        match self.resolve(op, path, true) {
            Ok(steps) => Some(steps),
            Err(problem) => {
                let (code, message) = self.path_problem(op, path, &problem, "`when` reads");
                let code = if code == "permissions.binding" {
                    "permissions.condition"
                } else {
                    code
                };
                self.error(
                    code,
                    &op.id,
                    Some(index),
                    format!("{message}; `when` reads input members only"),
                );
                None
            }
        }
    }

    /// The values compared against a member fit its type.
    fn compared(
        &mut self,
        op: &'a Operation,
        index: usize,
        path: &[String],
        steps: &[Step<'a>],
        values: &[Value],
    ) {
        let Some(step) = steps.last() else {
            return;
        };
        let text = path.join(".");
        let problem = match self.service.shape(&step.member.target) {
            Some(Shape::Enum(e)) => values.iter().find_map(|v| match v {
                Value::String(s) if e.values.iter().any(|ev| &ev.value == s) => None,
                Value::String(s) => Some(format!(
                    "{s:?} is not a value of `{}`; its values are {}",
                    step.member.target.name(),
                    e.values
                        .iter()
                        .map(|v| format!("{:?}", v.value))
                        .collect::<Vec<_>>()
                        .join(", ")
                )),
                other => Some(format!("`{text}` is an enum, compared with {other}")),
            }),
            Some(Shape::IntEnum(e)) => values.iter().find_map(|v| match v.as_i64() {
                Some(n) if e.values.iter().any(|ev| i64::from(ev.value) == n) => None,
                _ => Some(format!(
                    "{v} is not a value of `{}`",
                    step.member.target.name()
                )),
            }),
            // Arbitrary precision has no one equality every generator
            // agrees on (`1.0` and `1.00`): test it with `has`.
            Some(Shape::Simple(s))
                if matches!(s.kind, SimpleKind::BigInteger | SimpleKind::BigDecimal) =>
            {
                Some(format!(
                    "`{text}` is a {:?} value, which a condition cannot compare; test it with `has`",
                    s.kind
                ))
            }
            Some(Shape::Simple(s)) => {
                // Each literal must be a value of the member's type, so
                // every generator can state the comparison.
                let integer = |v: &Value, min: i64, max: i64| {
                    v.as_i64().is_some_and(|n| (min..=max).contains(&n))
                };
                let fits = |v: &Value| match s.kind {
                    SimpleKind::String => v.is_string(),
                    SimpleKind::Boolean => v.is_boolean(),
                    SimpleKind::Byte => integer(v, i8::MIN.into(), i8::MAX.into()),
                    SimpleKind::Short => integer(v, i16::MIN.into(), i16::MAX.into()),
                    SimpleKind::Integer => integer(v, i32::MIN.into(), i32::MAX.into()),
                    SimpleKind::Long => v.is_i64(),
                    #[allow(clippy::cast_possible_truncation)]
                    SimpleKind::Float => v.as_f64().is_some_and(|n| (n as f32).is_finite()),
                    SimpleKind::Double => v.as_f64().is_some_and(f64::is_finite),
                    _ => false,
                };
                values.iter().find(|v| !fits(v)).map(|v| {
                    format!(
                        "`{text}` is a {:?} value and cannot be compared with {v}",
                        s.kind
                    )
                })
            }
            _ => Some(format!(
                "`{text}` is not a scalar or enum; compare a scalar, or test it with `has`"
            )),
        };
        if let Some(problem) = problem {
            self.error("permissions.condition", &op.id, Some(index), problem);
        }
    }
}

/// Every literal a condition compares a member with.
pub(super) fn compared_values<'c>(
    condition: &'c Condition,
    out: &mut Vec<(&'c [String], &'c Value)>,
) {
    match condition {
        Condition::Has(_) => {}
        Condition::Equals(path, value) => out.push((path, value)),
        Condition::In(path, values) => out.extend(values.iter().map(|v| (path.as_slice(), v))),
        Condition::And(parts) | Condition::Or(parts) => {
            for part in parts {
                compared_values(part, out);
            }
        }
        Condition::Not(inner) => compared_values(inner, out),
    }
}

/// The member paths a condition guarantees present when it holds.
pub(super) fn present(condition: &Condition) -> BTreeSet<Vec<String>> {
    let prefixes = |path: &[String]| -> BTreeSet<Vec<String>> {
        (1..=path.len()).map(|n| path[..n].to_vec()).collect()
    };
    match condition {
        Condition::Has(path) | Condition::Equals(path, _) | Condition::In(path, _) => {
            prefixes(path)
        }
        Condition::And(parts) => parts.iter().flat_map(present).collect(),
        Condition::Or(parts) => {
            let mut sets = parts.iter().map(present);
            let first = sets.next().unwrap_or_default();
            sets.fold(first, |acc, set| acc.intersection(&set).cloned().collect())
        }
        Condition::Not(_) => BTreeSet::new(),
    }
}
