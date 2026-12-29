use std::collections::{BTreeMap, BTreeSet};

use crucible_ir::ShapeId;
use crucible_ir::ir::{Service, Shape};

use super::{Context, EnumChanges, error};
use crate::ast::{Migration, StepKind};
use crate::diagnostic::Diagnostic;

impl<'a> Context<'a> {
    /// The wire value of each value of enum `shape` in `service`, by name.
    fn wires(service: &Service, shape: &ShapeId) -> Option<BTreeMap<String, String>> {
        Some(match service.shapes.get(shape)? {
            Shape::Enum(e) => e
                .values
                .iter()
                .map(|value| (value.name.clone(), value.value.clone()))
                .collect(),
            Shape::IntEnum(e) => e
                .values
                .iter()
                .map(|value| (value.name.clone(), value.value.to_string()))
                .collect(),
            _ => return None,
        })
    }

    /// Composes, for each enum, the value renames and additions the
    /// migration declares, as the server applies them: one lookup per value
    /// each way. Refuses, at a step taking part, a composition that sends
    /// one newer value to two older ones, or two older values to one newer
    /// one (an older client's two values would read the same). Records the
    /// values whose removal or addition no step declares, so the enum's
    /// `compatibility.enum` finding is covered only when the steps explain
    /// the whole change.
    pub(super) fn enum_changes(&mut self, migration: &Migration) {
        let mut changes: BTreeMap<ShapeId, EnumChanges> = BTreeMap::new();
        for step in &migration.steps {
            match &step.kind {
                StepKind::Rename { path, to } => {
                    if let Ok((old, new)) = self.both(path)
                        && let Some(from) = old.member
                        && Self::wires(self.old, &old.shape).is_some()
                        && Self::wires(self.new, &new.shape).is_some()
                    {
                        let entry = changes.entry(new.shape).or_default();
                        entry.old = Some(old.shape);
                        entry.renames.push((from, to.name.clone(), path.span));
                    }
                }
                StepKind::Add {
                    path,
                    name: None,
                    downgrade,
                    ..
                } => {
                    if let Ok((old, new)) = self.both(path)
                        && let Some(value) = new.member
                        && Self::wires(self.old, &old.shape).is_some()
                        && Self::wires(self.new, &new.shape).is_some()
                    {
                        let entry = changes.entry(new.shape).or_default();
                        entry.old = Some(old.shape);
                        entry.adds.push((value, downgrade.name.clone(), path.span));
                    }
                }
                _ => {}
            }
        }
        for (shape, change) in changes {
            let (Some(older), Some(newer)) = (
                change
                    .old
                    .as_ref()
                    .and_then(|old| Self::wires(self.old, old)),
                Self::wires(self.new, &shape),
            ) else {
                continue;
            };
            let enum_name = shape.name();
            // Upgrade: what each older value becomes. Two reaching one
            // newer value could not be told apart again.
            let mut reached: BTreeMap<&str, Vec<(&str, Option<crate::span::Span>)>> =
                BTreeMap::new();
            for (name, wire) in &older {
                let target = match change.renames.iter().find(|(from, ..)| from == name) {
                    Some((_, to, span)) => newer.get(to).map(|wire| (wire.as_str(), Some(*span))),
                    None => newer
                        .values()
                        .find(|value| *value == wire)
                        .map(|wire| (wire.as_str(), None)),
                };
                if let Some((target, span)) = target {
                    reached.entry(target).or_default().push((name, span));
                }
            }
            for (target, sources) in &reached {
                if let [first, second, ..] = sources.as_slice()
                    && let Some(span) = sources.iter().find_map(|(_, span)| *span)
                {
                    self.enum_problems.push((
                        span,
                        format!(
                            "older clients' {enum_name}.{} and {enum_name}.{} would both be read as `{target}`; rename to a value the release did not have",
                            first.0, second.0
                        ),
                    ));
                }
            }
            // Downgrade: what older clients see of each newer value. Two
            // steps sending it two ways is ambiguous.
            for (name, wire) in &newer {
                let mut seen: Vec<(&str, Option<crate::span::Span>)> = change
                    .renames
                    .iter()
                    .filter(|(_, to, _)| to == name)
                    .map(|(from, _, span)| (from.as_str(), Some(*span)))
                    .chain(
                        change
                            .adds
                            .iter()
                            .filter(|(value, ..)| value == name)
                            .map(|(_, downgrade, span)| (downgrade.as_str(), Some(*span))),
                    )
                    .collect();
                if seen.is_empty() {
                    continue;
                }
                // A value the release already had stays itself, unless a
                // rename took it away.
                if let Some((kept, _)) = older.iter().find(|(old, value)| {
                    *value == wire && !change.renames.iter().any(|(from, ..)| from == *old)
                }) {
                    seen.push((kept, None));
                }
                let names: BTreeSet<&str> = seen.iter().map(|(name, _)| *name).collect();
                let names: Vec<&str> = names.into_iter().collect();
                if let [first, second, ..] = names.as_slice()
                    && let Some(span) = seen.iter().find_map(|(_, span)| *span)
                {
                    self.enum_problems.push((
                        span,
                        format!(
                            "{enum_name}.{name} would reach older clients as both {enum_name}.{first} and {enum_name}.{second}; declare one step for it"
                        ),
                    ));
                }
            }
            // What changed on the wire that no step declares.
            let explained_old: BTreeSet<&str> = change
                .renames
                .iter()
                .filter_map(|(from, ..)| older.get(from).map(String::as_str))
                .collect();
            let explained_new: BTreeSet<&str> = change
                .renames
                .iter()
                .map(|(_, to, _)| to)
                .chain(change.adds.iter().map(|(value, ..)| value))
                .filter_map(|name| newer.get(name).map(String::as_str))
                .collect();
            let older_wires: BTreeSet<&str> = older.values().map(String::as_str).collect();
            let newer_wires: BTreeSet<&str> = newer.values().map(String::as_str).collect();
            let mut missing: Vec<String> = older
                .iter()
                .filter(|(_, wire)| {
                    !newer_wires.contains(wire.as_str()) && !explained_old.contains(wire.as_str())
                })
                .map(|(name, _)| format!("{name} removed"))
                .collect();
            missing.extend(
                newer
                    .iter()
                    .filter(|(_, wire)| {
                        !older_wires.contains(wire.as_str())
                            && !explained_new.contains(wire.as_str())
                    })
                    .map(|(name, _)| format!("{name} added")),
            );
            if !missing.is_empty() {
                self.unexplained.insert(shape, missing);
            }
        }
    }

    /// What `enum_changes` found wrong with the step at `span`.
    pub(super) fn enum_problem(&self, span: crate::span::Span) -> Option<Diagnostic> {
        self.enum_problems
            .iter()
            .find(|(at, _)| *at == span)
            .map(|(at, message)| error(*at, message.clone()))
    }
}
