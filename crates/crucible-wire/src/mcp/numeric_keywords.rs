//! Exact-decimal overrides for `jsonschema` 0.26.2 keywords that otherwise call
//! `Number::as_f64().expect("Always valid")` or round numbers under
//! `serde_json/arbitrary_precision`.

use super::exact_number::{ExactDivisor, ExactNumber, HashedJson, json_equal};
use jsonschema::paths::{LazyLocation, Location};
use jsonschema::{Keyword, ValidationError, ValidationOptions};
use serde_json::{Map, Value};
use std::cmp::Ordering;
use std::collections::HashSet;

const TYPE_NULL: u8 = 1 << 0;
const TYPE_BOOLEAN: u8 = 1 << 1;
const TYPE_INTEGER: u8 = 1 << 2;
const TYPE_NUMBER: u8 = 1 << 3;
const TYPE_STRING: u8 = 1 << 4;
const TYPE_ARRAY: u8 = 1 << 5;
const TYPE_OBJECT: u8 = 1 << 6;

/// The error of a number that is infinity in the type its `format` names.
pub(crate) const TOO_LARGE_FOR_FORMAT: &str = "number is too large for its format";

const UNIQUE_HASH_THRESHOLD: usize = 15;

/// Internal annotation key on the build-only schema copy carrying the original
/// exact `multipleOf` literal when `jsonschema` 0.26.2's meta-schema validator
/// cannot accept it directly. Stored on the parent schema object so it travels
/// across `$ref` and recursive references.
const EXACT_MULTIPLE_OF_KEY: &str = "\0crucible_exact_multiple_of";

const COUNT_KEYWORDS: &[&str] = &[
    "minLength",
    "maxLength",
    "minItems",
    "maxItems",
    "minProperties",
    "maxProperties",
    "minContains",
    "maxContains",
];

const SCHEMA_MAP_KEYWORDS: &[&str] = &[
    "$defs",
    "definitions",
    "properties",
    "patternProperties",
    "dependentSchemas",
    "dependencies",
];

const SUBSCHEMA_KEYWORDS: &[&str] = &[
    "additionalProperties",
    "unevaluatedProperties",
    "propertyNames",
    "items",
    "additionalItems",
    "unevaluatedItems",
    "contains",
    "not",
    "if",
    "then",
    "else",
    "contentSchema",
];

const SUBSCHEMA_ARRAY_KEYWORDS: &[&str] = &["allOf", "anyOf", "oneOf", "prefixItems"];

/// Register exact-decimal implementations of every numeric/equality keyword on `options`.
///
/// With `finite_floats`, a `number` of format `float` or `double` must also be
/// finite once read as that type, as the HTTP codec requires.
pub(crate) fn register(
    options: &mut ValidationOptions,
    has_rewritten_multiple: bool,
    finite_floats: bool,
) {
    options
        .with_keyword("type", compile_type(finite_floats))
        .with_keyword("minimum", compile_bound(BoundKind::Minimum))
        .with_keyword("maximum", compile_bound(BoundKind::Maximum))
        .with_keyword(
            "exclusiveMinimum",
            compile_bound(BoundKind::ExclusiveMinimum),
        )
        .with_keyword(
            "exclusiveMaximum",
            compile_bound(BoundKind::ExclusiveMaximum),
        )
        .with_keyword("multipleOf", compile_multiple_of(has_rewritten_multiple))
        .with_keyword("const", compile_const)
        .with_keyword("enum", compile_enum)
        .with_keyword("uniqueItems", compile_unique_items);
}

/// `jsonschema` 0.26.2 always runs its built-in Draft 2020-12 meta-schema validator
/// before compiling keywords, and that validator calls `as_f64().expect(...)` on
/// `multipleOf` (`exclusiveMinimum: 0`) and count keywords (`type: integer, minimum: 0`).
///
/// Inspect subschemas before `build()` (never touching data keywords such as
/// `const`, `enum`, or `default`):
/// - Reject any non-f64 or tiny non-zero count keyword cleanly instead of panicking.
/// - For any `multipleOf` whose divisor is outside `f64` or underflows to `0.0`,
///   validate positivity here, stash its exact text on the parent object in a
///   build-only copy, and substitute `1` so meta-schema validation succeeds while
///   `compile_multiple_of` still compiles the exact divisor (including across `$ref`).
///
/// Returns the schema to pass to `build()` and whether any `multipleOf` node was rewritten.
pub(crate) fn prepare_schema_for_build<'a>(
    schema: &'a Value,
) -> Result<(std::borrow::Cow<'a, Value>, bool), String> {
    if !needs_meta_rewrite(schema) {
        return Ok((std::borrow::Cow::Borrowed(schema), false));
    }
    let mut owned = schema.clone();
    let mut rewrote_multiple = false;
    rewrite_schema_node(&mut owned, &mut rewrote_multiple)?;
    Ok((std::borrow::Cow::Owned(owned), rewrote_multiple))
}

fn number_breaks_meta(n: &serde_json::Number) -> bool {
    match n.as_f64() {
        None => true,
        Some(0.0) => !ExactNumber::is_zero_str(n.as_str()),
        _ => false,
    }
}

fn needs_meta_rewrite(schema: &Value) -> bool {
    let mut stack = vec![schema];
    while let Some(node) = stack.pop() {
        let Some(map) = node.as_object() else {
            continue;
        };
        for (k, val) in map {
            let key = k.as_str();
            if (key == "multipleOf" || COUNT_KEYWORDS.contains(&key))
                && val.as_number().is_some_and(number_breaks_meta)
            {
                return true;
            }
            if SCHEMA_MAP_KEYWORDS.contains(&key) {
                if let Some(sub) = val.as_object() {
                    stack.extend(sub.values());
                }
            } else if SUBSCHEMA_KEYWORDS.contains(&key) {
                stack.push(val);
            } else if SUBSCHEMA_ARRAY_KEYWORDS.contains(&key)
                && let Some(items) = val.as_array()
            {
                stack.extend(items);
            }
        }
    }
    false
}

fn rewrite_schema_node(node: &mut Value, rewrote_multiple: &mut bool) -> Result<(), String> {
    let Some(map) = node.as_object_mut() else {
        return Ok(());
    };
    // Strip any pre-existing internal key so a schema author cannot spoof a rewrite.
    map.remove(EXACT_MULTIPLE_OF_KEY);
    let mut stashed_multiple: Option<String> = None;
    for (k, val) in map.iter_mut() {
        let key = k.as_str();
        if key == "multipleOf"
            && let Some(n) = val.as_number()
            && number_breaks_meta(n)
        {
            let raw = n.as_str().to_owned();
            let Some(exact) = ExactNumber::parse(&raw) else {
                return Err("invalid `multipleOf` number".into());
            };
            if !exact.is_positive() {
                return Err("`multipleOf` must be strictly greater than 0".into());
            }
            stashed_multiple = Some(raw);
            *val = Value::from(1);
            continue;
        }
        if COUNT_KEYWORDS.contains(&key)
            && let Some(n) = val.as_number()
            && number_breaks_meta(n)
        {
            return Err(format!(
                "`{key}` must be a non-negative integer within range"
            ));
        }
        if SCHEMA_MAP_KEYWORDS.contains(&key) {
            if let Some(sub) = val.as_object_mut() {
                for child in sub.values_mut() {
                    rewrite_schema_node(child, rewrote_multiple)?;
                }
            }
        } else if SUBSCHEMA_KEYWORDS.contains(&key) {
            rewrite_schema_node(val, rewrote_multiple)?;
        } else if SUBSCHEMA_ARRAY_KEYWORDS.contains(&key)
            && let Some(items) = val.as_array_mut()
        {
            for child in items {
                rewrite_schema_node(child, rewrote_multiple)?;
            }
        }
    }
    if let Some(raw) = stashed_multiple {
        *rewrote_multiple = true;
        map.insert(EXACT_MULTIPLE_OF_KEY.to_owned(), Value::String(raw));
    }
    Ok(())
}

fn type_bit(name: &str) -> Option<u8> {
    match name {
        "null" => Some(TYPE_NULL),
        "boolean" => Some(TYPE_BOOLEAN),
        "integer" => Some(TYPE_INTEGER),
        "number" => Some(TYPE_NUMBER),
        "string" => Some(TYPE_STRING),
        "array" => Some(TYPE_ARRAY),
        "object" => Some(TYPE_OBJECT),
        _ => None,
    }
}

struct ExactType {
    mask: u8,
    float: Option<FloatFormat>,
    location: Location,
}

#[derive(Clone, Copy)]
enum FloatFormat {
    Single,
    Double,
}

impl FloatFormat {
    /// Whether `text` stays finite when read as this type.
    fn holds(self, text: &str) -> bool {
        text.parse::<f64>().is_ok_and(|value| match self {
            Self::Single => (value as f32).is_finite(),
            Self::Double => value.is_finite(),
        })
    }
}

impl Keyword for ExactType {
    fn validate<'i>(
        &self,
        instance: &'i Value,
        location: &LazyLocation,
    ) -> Result<(), ValidationError<'i>> {
        if !self.is_valid(instance) {
            return Err(ValidationError::custom(
                self.location.clone(),
                location.into(),
                instance,
                if self.matches_type(instance) {
                    TOO_LARGE_FOR_FORMAT
                } else {
                    "value does not match `type`"
                },
            ));
        }
        Ok(())
    }

    fn is_valid(&self, instance: &Value) -> bool {
        self.matches_type(instance)
            && match (self.float, instance) {
                (Some(float), Value::Number(n)) => float.holds(n.as_str()),
                _ => true,
            }
    }
}

impl ExactType {
    fn matches_type(&self, instance: &Value) -> bool {
        match instance {
            Value::Null => self.mask & TYPE_NULL != 0,
            Value::Bool(_) => self.mask & TYPE_BOOLEAN != 0,
            Value::String(_) => self.mask & TYPE_STRING != 0,
            Value::Array(_) => self.mask & TYPE_ARRAY != 0,
            Value::Object(_) => self.mask & TYPE_OBJECT != 0,
            Value::Number(n) => {
                (self.mask & TYPE_NUMBER != 0)
                    || ((self.mask & TYPE_INTEGER != 0) && ExactNumber::is_integer_str(n.as_str()))
            }
        }
    }
}

// `jsonschema::ValidationOptions::with_keyword` requires returning `ValidationError<'a>` unboxed.
#[allow(clippy::result_large_err)]
fn compile_type(
    finite_floats: bool,
) -> impl for<'a> Fn(
    &'a Map<String, Value>,
    &'a Value,
    Location,
) -> Result<Box<dyn Keyword>, ValidationError<'a>>
+ Send
+ Sync
+ 'static {
    move |parent, schema, location| {
        let float = match parent.get("format").and_then(Value::as_str) {
            Some("float") if finite_floats => Some(FloatFormat::Single),
            Some("double") if finite_floats => Some(FloatFormat::Double),
            _ => None,
        };
        exact_type(schema, float, location)
    }
}

#[allow(clippy::result_large_err)]
fn exact_type<'a>(
    schema: &'a Value,
    float: Option<FloatFormat>,
    location: Location,
) -> Result<Box<dyn Keyword>, ValidationError<'a>> {
    let mut mask = 0_u8;
    match schema {
        Value::String(name) => {
            mask |= type_bit(name).ok_or_else(|| {
                ValidationError::custom(Location::new(), location.clone(), schema, "invalid type")
            })?;
        }
        Value::Array(items) if !items.is_empty() => {
            for item in items {
                let name = item.as_str().ok_or_else(|| {
                    ValidationError::custom(
                        Location::new(),
                        location.clone(),
                        item,
                        "type must be a string",
                    )
                })?;
                mask |= type_bit(name).ok_or_else(|| {
                    ValidationError::custom(Location::new(), location.clone(), item, "invalid type")
                })?;
            }
        }
        _ => {
            return Err(ValidationError::custom(
                Location::new(),
                location,
                schema,
                "type must be a string or non-empty array of strings",
            ));
        }
    }
    Ok(Box::new(ExactType {
        mask,
        float,
        location,
    }))
}

#[derive(Clone, Copy)]
enum BoundKind {
    Minimum,
    Maximum,
    ExclusiveMinimum,
    ExclusiveMaximum,
}

impl BoundKind {
    fn holds(self, ord: Ordering) -> bool {
        match self {
            Self::Minimum => ord != Ordering::Less,
            Self::Maximum => ord != Ordering::Greater,
            Self::ExclusiveMinimum => ord == Ordering::Greater,
            Self::ExclusiveMaximum => ord == Ordering::Less,
        }
    }
}

struct ExactBound {
    kind: BoundKind,
    limit: ExactNumber,
    location: Location,
}

impl Keyword for ExactBound {
    fn validate<'i>(
        &self,
        instance: &'i Value,
        location: &LazyLocation,
    ) -> Result<(), ValidationError<'i>> {
        if self.is_valid(instance) {
            Ok(())
        } else {
            Err(ValidationError::custom(
                self.location.clone(),
                location.into(),
                instance,
                "number is out of bounds",
            ))
        }
    }

    fn is_valid(&self, instance: &Value) -> bool {
        let Value::Number(n) = instance else {
            return true;
        };
        ExactNumber::parse(n.as_str()).is_some_and(|v| self.kind.holds(v.cmp(&self.limit)))
    }
}

#[allow(clippy::result_large_err)]
fn compile_bound(
    kind: BoundKind,
) -> impl for<'a> Fn(
    &'a Map<String, Value>,
    &'a Value,
    Location,
) -> Result<Box<dyn Keyword>, ValidationError<'a>>
+ Send
+ Sync
+ 'static {
    move |_, schema, location| {
        let Some(n) = schema.as_number() else {
            return Err(ValidationError::custom(
                Location::new(),
                location,
                schema,
                "numeric bound must be a number",
            ));
        };
        let Some(limit) = ExactNumber::parse(n.as_str()) else {
            return Err(ValidationError::custom(
                Location::new(),
                location,
                schema,
                "invalid numeric bound",
            ));
        };
        Ok(Box::new(ExactBound {
            kind,
            limit,
            location,
        }))
    }
}

struct ExactMultipleOf {
    divisor: ExactDivisor,
    location: Location,
}

impl Keyword for ExactMultipleOf {
    fn validate<'i>(
        &self,
        instance: &'i Value,
        location: &LazyLocation,
    ) -> Result<(), ValidationError<'i>> {
        if self.is_valid(instance) {
            Ok(())
        } else {
            Err(ValidationError::custom(
                self.location.clone(),
                location.into(),
                instance,
                "number is not a multiple of divisor",
            ))
        }
    }

    fn is_valid(&self, instance: &Value) -> bool {
        let Value::Number(n) = instance else {
            return true;
        };
        ExactNumber::parse(n.as_str()).is_some_and(|v| self.divisor.divides(&v))
    }
}

#[allow(clippy::result_large_err)]
fn compile_multiple_of(
    has_rewritten_multiple: bool,
) -> impl for<'a> Fn(
    &'a Map<String, Value>,
    &'a Value,
    Location,
) -> Result<Box<dyn Keyword>, ValidationError<'a>>
+ Send
+ Sync
+ 'static {
    move |parent, schema, location| {
        let raw = if has_rewritten_multiple
            && let Some(override_text) = parent.get(EXACT_MULTIPLE_OF_KEY).and_then(Value::as_str)
        {
            override_text
        } else if let Some(n) = schema.as_number() {
            n.as_str()
        } else {
            return Err(ValidationError::custom(
                Location::new(),
                location,
                schema,
                "`multipleOf` must be a number",
            ));
        };
        let Some(divisor) = ExactNumber::parse(raw).and_then(|num| ExactDivisor::from_number(&num))
        else {
            return Err(ValidationError::custom(
                Location::new(),
                location,
                schema,
                "`multipleOf` must be strictly greater than 0",
            ));
        };
        Ok(Box::new(ExactMultipleOf { divisor, location }))
    }
}

enum ExactConstTarget {
    Number(ExactNumber),
    Other(Value),
}

struct ExactConst {
    expected: ExactConstTarget,
    location: Location,
}

impl Keyword for ExactConst {
    fn validate<'i>(
        &self,
        instance: &'i Value,
        location: &LazyLocation,
    ) -> Result<(), ValidationError<'i>> {
        if self.is_valid(instance) {
            Ok(())
        } else {
            Err(ValidationError::custom(
                self.location.clone(),
                location.into(),
                instance,
                "value does not match `const`",
            ))
        }
    }

    fn is_valid(&self, instance: &Value) -> bool {
        match (&self.expected, instance) {
            (ExactConstTarget::Number(expected), Value::Number(n)) => {
                ExactNumber::parse(n.as_str()).is_some_and(|v| v == *expected)
            }
            (ExactConstTarget::Number(_), _) => false,
            (ExactConstTarget::Other(expected), _) => json_equal(instance, expected),
        }
    }
}

#[allow(clippy::result_large_err)]
fn compile_const<'a>(
    _: &'a Map<String, Value>,
    schema: &'a Value,
    location: Location,
) -> Result<Box<dyn Keyword>, ValidationError<'a>> {
    let expected = match schema {
        Value::Number(n) => ExactNumber::parse(n.as_str())
            .map(ExactConstTarget::Number)
            .ok_or_else(|| {
                ValidationError::custom(
                    Location::new(),
                    location.clone(),
                    schema,
                    "invalid numeric `const`",
                )
            })?,
        other => ExactConstTarget::Other(other.clone()),
    };
    Ok(Box::new(ExactConst { expected, location }))
}

struct ExactEnum {
    numbers: HashSet<ExactNumber>,
    others: Vec<Value>,
    location: Location,
}

impl Keyword for ExactEnum {
    fn validate<'i>(
        &self,
        instance: &'i Value,
        location: &LazyLocation,
    ) -> Result<(), ValidationError<'i>> {
        if self.is_valid(instance) {
            Ok(())
        } else {
            Err(ValidationError::custom(
                self.location.clone(),
                location.into(),
                instance,
                "value is not one of `enum`",
            ))
        }
    }

    fn is_valid(&self, instance: &Value) -> bool {
        if let Value::Number(n) = instance {
            if self.numbers.is_empty() {
                return false;
            }
            ExactNumber::parse(n.as_str()).is_some_and(|v| self.numbers.contains(&v))
        } else {
            self.others.iter().any(|item| json_equal(instance, item))
        }
    }
}

#[allow(clippy::result_large_err)]
fn compile_enum<'a>(
    _: &'a Map<String, Value>,
    schema: &'a Value,
    location: Location,
) -> Result<Box<dyn Keyword>, ValidationError<'a>> {
    let Some(items) = schema.as_array() else {
        return Err(ValidationError::custom(
            Location::new(),
            location,
            schema,
            "`enum` must be an array",
        ));
    };
    let mut numbers = HashSet::new();
    let mut others = Vec::new();
    for item in items {
        if let Value::Number(n) = item {
            let exact = ExactNumber::parse(n.as_str()).ok_or_else(|| {
                ValidationError::custom(
                    Location::new(),
                    location.clone(),
                    item,
                    "invalid numeric `enum` value",
                )
            })?;
            numbers.insert(exact);
        } else {
            others.push(item.clone());
        }
    }
    Ok(Box::new(ExactEnum {
        numbers,
        others,
        location,
    }))
}

struct ExactUniqueItems {
    enabled: bool,
    location: Location,
}

impl Keyword for ExactUniqueItems {
    fn validate<'i>(
        &self,
        instance: &'i Value,
        location: &LazyLocation,
    ) -> Result<(), ValidationError<'i>> {
        if self.is_valid(instance) {
            Ok(())
        } else {
            Err(ValidationError::custom(
                self.location.clone(),
                location.into(),
                instance,
                "array has duplicate items",
            ))
        }
    }

    fn is_valid(&self, instance: &Value) -> bool {
        if !self.enabled {
            return true;
        }
        let Value::Array(items) = instance else {
            return true;
        };
        if items.len() <= 1 {
            return true;
        }
        if items.len() <= UNIQUE_HASH_THRESHOLD {
            for i in 0..items.len() {
                for j in (i + 1)..items.len() {
                    if json_equal(&items[i], &items[j]) {
                        return false;
                    }
                }
            }
            return true;
        }
        let mut seen = HashSet::with_capacity(items.len());
        items.iter().all(|item| seen.insert(HashedJson(item)))
    }
}

#[allow(clippy::result_large_err)]
fn compile_unique_items<'a>(
    _: &'a Map<String, Value>,
    schema: &'a Value,
    location: Location,
) -> Result<Box<dyn Keyword>, ValidationError<'a>> {
    let Some(enabled) = schema.as_bool() else {
        return Err(ValidationError::custom(
            Location::new(),
            location,
            schema,
            "`uniqueItems` must be a boolean",
        ));
    };
    Ok(Box::new(ExactUniqueItems { enabled, location }))
}
