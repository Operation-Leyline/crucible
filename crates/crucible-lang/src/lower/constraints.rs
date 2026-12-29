use std::cmp::Ordering;
use std::collections::BTreeSet;

use crucible_ir::ShapeId;
use crucible_ir::decimal;
use crucible_ir::ir::{Bounds, Constraints, Shape, SimpleKind, TimestampFormat};
use serde_json::{Map as JsonMap, Value as Json};

use super::{ConstraintInfo, Lowerer, Pending, STRUCTURE_DEFAULT, UNION_DEFAULT, builtin};
use crate::ast::{Constraint, ConstraintValue, Value};
use crate::literal::resolve_enum_symbols;
use crate::span::Span;

impl<'a> Lowerer<'a> {
    pub(super) fn constraint_block(&mut self, file: usize, block: &[Constraint]) -> ConstraintInfo {
        let mut info = ConstraintInfo::default();
        for constraint in block {
            let name = constraint.name.name.as_str();
            match (name, &constraint.value) {
                ("length", ConstraintValue::Range { min, max }) => {
                    let mut bounds = Bounds {
                        min: None,
                        max: None,
                    };
                    let mut value = JsonMap::new();
                    for (key, literal, slot) in
                        [("min", min, &mut bounds.min), ("max", max, &mut bounds.max)]
                    {
                        let Some(literal) = literal else {
                            continue;
                        };
                        match literal.text.parse::<u64>() {
                            Ok(number) => {
                                *slot = Some(number);
                                value.insert(key.into(), Json::Number(number.into()));
                            }
                            Err(_) => self.error(
                                file,
                                literal.span,
                                "a length is a whole number of zero or more",
                            ),
                        }
                    }
                    if let (Some(min), Some(max)) = (bounds.min, bounds.max)
                        && min > max
                    {
                        self.error(file, constraint.span, "the minimum length exceeds the maximum");
                    }
                    info.constraints.length = Some(bounds);
                    info.traits.insert(builtin("length"), Json::Object(value));
                }
                ("range", ConstraintValue::Range { min, max }) => {
                    let mut value = JsonMap::new();
                    let min = min.as_ref().and_then(|n| self.number(file, n));
                    let max = max.as_ref().and_then(|n| self.number(file, n));
                    if let Some(min) = &min {
                        value.insert("min".into(), Json::Number(min.clone()));
                    }
                    if let Some(max) = &max {
                        value.insert("max".into(), Json::Number(max.clone()));
                    }
                    // Exactly, as written: in `f64` the ends of
                    // `0.30000000000000001..0.3` are equal.
                    if let (Some(lo), Some(hi)) = (&min, &max)
                        && decimal::compare(lo, hi) == Some(Ordering::Greater)
                    {
                        self.error(file, constraint.span, "the minimum exceeds the maximum");
                    }
                    info.constraints.range = Some(Bounds { min, max });
                    info.traits.insert(builtin("range"), Json::Object(value));
                }
                ("pattern", ConstraintValue::Value(Value::Str(pattern))) => {
                    info.constraints.pattern = Some(pattern.value.clone());
                    info.traits
                        .insert(builtin("pattern"), Json::String(pattern.value.clone()));
                }
                ("unique", ConstraintValue::Flag) => {
                    info.constraints.unique_items = true;
                    info.traits
                        .insert(builtin("uniqueItems"), Json::Object(JsonMap::new()));
                }
                ("format", ConstraintValue::Value(Value::Ident(format))) => {
                    let parsed = match format.name.as_str() {
                        "date-time" => Some(TimestampFormat::DateTime),
                        "http-date" => Some(TimestampFormat::HttpDate),
                        "epoch-seconds" => Some(TimestampFormat::EpochSeconds),
                        _ => None,
                    };
                    match parsed {
                        Some(parsed) => {
                            info.format = Some(parsed);
                            info.traits.insert(
                                builtin("timestampFormat"),
                                Json::String(format.name.clone()),
                            );
                        }
                        None => self.error(
                            file,
                            format.span,
                            "a timestamp format is `date-time`, `http-date` or `epoch-seconds`",
                        ),
                    }
                }
                ("mediaType", ConstraintValue::Value(Value::Str(media))) => {
                    info.media_type = Some(media.value.clone());
                    info.traits
                        .insert(builtin("mediaType"), Json::String(media.value.clone()));
                }
                _ => self.error(
                    file,
                    constraint.span,
                    format!(
                        "unknown or malformed constraint `{name}`: constraints are `length a..b`, \
                         `range a..b`, `pattern \"..\"`, `unique`, `format ..` and `mediaType \"..\"`"
                    ),
                ),
            }
        }
        info
    }

    /// What kind of value a constraint would constrain at `id`.
    pub(super) fn on_shape(&self, id: &ShapeId) -> On {
        match (self.shapes.get(id), self.pending.get(id)) {
            (Some(Shape::Simple(simple)), _) => on_kind(simple.kind),
            (Some(Shape::Enum(_)), _) => On::StringEnum,
            (Some(Shape::List(_)), _) | (None, Some(Pending::List(_))) => On::List,
            (Some(Shape::Map(_)), _) | (None, Some(Pending::Map(_))) => On::Map,
            _ => On::Other,
        }
    }

    /// Each constraint applies to some kinds of value, once, and a pattern
    /// must be one the generated validators can run. `member` positions
    /// report `mediaType` themselves.
    pub(super) fn check_constraints(
        &mut self,
        file: usize,
        block: &[Constraint],
        on: On,
        member: bool,
    ) {
        let mut seen = BTreeSet::new();
        for constraint in block {
            let name = constraint.name.name.as_str();
            if !seen.insert(name) {
                self.error(
                    file,
                    constraint.span,
                    format!("`{name}` is given twice; give each constraint once"),
                );
                continue;
            }
            let (applies, what) = match name {
                "length" => (
                    matches!(on, On::Text | On::Blob | On::List | On::Map),
                    "a string, blob, list or map",
                ),
                "range" => (on == On::Number, "a number"),
                "pattern" => (on == On::Text, "a string"),
                "unique" => (on == On::List, "a list"),
                "format" => (on == On::Timestamp, "a timestamp"),
                "mediaType" if !member => (matches!(on, On::Text | On::Blob), "a blob or string"),
                _ => continue,
            };
            if !applies {
                self.error(
                    file,
                    constraint.span,
                    format!("`{name}` constrains {what}, which this is not"),
                );
            }
            if name == "pattern"
                && let ConstraintValue::Value(Value::Str(pattern)) = &constraint.value
                && let Some(problem) = crucible_ir::validate::pattern_problem(&pattern.value)
            {
                self.error(
                    file,
                    pattern.span,
                    format!("this pattern cannot be checked: {problem}"),
                );
            }
        }
    }

    /// A member's default, as the IR carries it: checked against the target
    /// and its constraints, and an enum value named by its symbol written as
    /// its wire value.
    pub(super) fn default_value(
        &mut self,
        file: usize,
        span: Span,
        value: &Value,
        target: &ShapeId,
        constraints: &Constraints,
    ) -> Json {
        let mut json = self.json(file, value);
        // A recursive target is still pending: its kind is all there is.
        let pending = match self.pending.get(target) {
            Some(Pending::Union) => Some(UNION_DEFAULT),
            Some(Pending::Structure) => Some(STRUCTURE_DEFAULT),
            _ => None,
        };
        if let Some(message) = pending {
            self.error(file, span, message);
            return json;
        }
        match self.shapes.get(target) {
            Some(Shape::Simple(simple)) if simple.kind == SimpleKind::Timestamp => {
                self.error(
                    file,
                    span,
                    "timestamp defaults are not supported by the compiler yet",
                );
                return json;
            }
            Some(Shape::Union(_)) => {
                self.error(file, span, UNION_DEFAULT);
                return json;
            }
            Some(Shape::Structure(_)) => {
                self.error(file, span, STRUCTURE_DEFAULT);
                return json;
            }
            _ => {}
        }
        for problem in resolve_enum_symbols(&self.shapes, target, value, &mut json) {
            self.error(file, span, problem);
        }
        for problem in
            crucible_ir::validate::value(&self.shapes, "the default", target, constraints, &json)
        {
            self.error(file, span, problem);
        }
        json
    }
}

/// What a constraint would constrain.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum On {
    Text,
    StringEnum,
    Blob,
    Number,
    Timestamp,
    List,
    Map,
    Other,
}

pub(super) fn on_kind(kind: SimpleKind) -> On {
    match kind {
        SimpleKind::String => On::Text,
        SimpleKind::Blob => On::Blob,
        SimpleKind::Timestamp => On::Timestamp,
        SimpleKind::Byte
        | SimpleKind::Short
        | SimpleKind::Integer
        | SimpleKind::Long
        | SimpleKind::Float
        | SimpleKind::Double
        | SimpleKind::BigInteger
        | SimpleKind::BigDecimal => On::Number,
        SimpleKind::Boolean | SimpleKind::Document => On::Other,
    }
}

/// Whether the bounds `[min, max]` lie inside `[outer_min, outer_max]`;
/// a missing bound is unbounded.
pub(super) fn within<T>(
    min: Option<T>,
    max: Option<T>,
    outer_min: Option<T>,
    outer_max: Option<T>,
    cmp: impl Fn(&T, &T) -> std::cmp::Ordering,
) -> bool {
    let low = match (&min, &outer_min) {
        (_, None) => true,
        (None, Some(_)) => false,
        (Some(min), Some(outer)) => cmp(min, outer).is_ge(),
    };
    let high = match (&max, &outer_max) {
        (_, None) => true,
        (None, Some(_)) => false,
        (Some(max), Some(outer)) => cmp(max, outer).is_le(),
    };
    low && high
}
