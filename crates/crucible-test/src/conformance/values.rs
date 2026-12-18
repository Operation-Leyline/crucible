//! A wire value against its member: type, null, length, range, pattern, enum.

use super::{Finding, FindingKind};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use crucible_ir::ShapeId;
use crucible_ir::ir::{
    Bindings, Bounds, Constraints, Member, Number, Service, Shape, SimpleKind, Structure,
    TimestampFormat,
};
use crucible_wire::text;
use http::HeaderMap;
use regex::Regex;
use serde_json::{Map, Value};
use std::collections::HashMap;

pub(super) struct Checker<'a> {
    service: &'a Service,
    patterns: &'a HashMap<String, Regex>,
    findings: Vec<Finding>,
}

impl<'a> Checker<'a> {
    pub fn new(service: &'a Service, patterns: &'a HashMap<String, Regex>) -> Self {
        Self {
            service,
            patterns,
            findings: Vec::new(),
        }
    }

    pub fn push(&mut self, at: impl Into<String>, kind: FindingKind, message: impl Into<String>) {
        self.findings.push(Finding::new(at, kind, message));
    }

    pub fn into_findings(self) -> Vec<Finding> {
        self.findings
    }

    /// A structure's JSON object. `body` names the members the object may
    /// carry (the rest travel in headers or a payload); `None` allows every
    /// member, as at any depth below the body.
    pub fn structure(
        &mut self,
        at: &str,
        id: &ShapeId,
        structure: &Structure,
        object: &Map<String, Value>,
        body: Option<&[String]>,
        bindings: &Bindings,
    ) {
        let carried = |name: &str| body.is_none_or(|body| body.iter().any(|m| m == name));
        for key in object.keys() {
            if structure.member(key).is_none() {
                self.push(
                    format!("{at}/{key}"),
                    FindingKind::UndeclaredMember,
                    format!("not a member of {}", id.name()),
                );
            } else if !carried(key) {
                let place = bindings
                    .headers
                    .iter()
                    .find(|binding| &binding.member == key)
                    .map_or("outside the body".to_owned(), |binding| {
                        format!("in header {}", binding.name)
                    });
                self.push(
                    format!("{at}/{key}"),
                    FindingKind::UndeclaredMember,
                    format!("the model carries it {place}, not in the body"),
                );
            }
        }
        for member in &structure.members {
            if !carried(&member.name) {
                continue;
            }
            let path = format!("{at}/{}", member.name);
            match object.get(&member.name) {
                // An absent optional is omitted. Only a clearable input
                // member says "cleared" with an explicit null; the model
                // has no clearable output member, so a response never may.
                Some(Value::Null) if member.clearable && !member.required => {}
                Some(Value::Null) => self.push(
                    path,
                    FindingKind::UnexpectedNull,
                    "null, but the member is not clearable",
                ),
                Some(value) => self.value(&path, member, value),
                None if member.required_without_default() => {
                    self.push(path, FindingKind::MissingMember, "required and absent");
                }
                None => {}
            }
        }
    }

    /// `value` as `member` (a structure member, list item, or map key or
    /// value) allows it: its target's kind and the member's constraints.
    pub fn value(&mut self, at: &str, member: &Member, value: &Value) {
        let format = self.service.document_timestamp_format(member);
        self.typed(at, member, value, format);
    }

    fn typed(&mut self, at: &str, member: &Member, value: &Value, format: TimestampFormat) {
        let Some(shape) = self.service.shape(&member.target) else {
            // A prelude shape the service does not list: nothing to check.
            return;
        };
        match shape {
            Shape::Unit { .. } => {
                if value.as_object().is_none_or(|object| !object.is_empty()) {
                    self.push(at, FindingKind::Type, "not an empty object");
                }
            }
            Shape::Simple(simple) => {
                self.simple(at, simple.kind, &member.constraints, value, format)
            }
            Shape::Enum(shape) => {
                let known = value
                    .as_str()
                    .is_some_and(|text| shape.values.iter().any(|v| v.value == text));
                if !known {
                    self.push(
                        at,
                        FindingKind::Enum,
                        format!("{value} is not a value of {}", member.target.name()),
                    );
                }
            }
            Shape::IntEnum(shape) => {
                let known = value.as_i64().is_some_and(|number| {
                    shape.values.iter().any(|v| i64::from(v.value) == number)
                });
                if !known {
                    self.push(
                        at,
                        FindingKind::Enum,
                        format!("{value} is not a value of {}", member.target.name()),
                    );
                }
            }
            Shape::List(list) => {
                let Some(items) = value.as_array() else {
                    self.push(
                        at,
                        FindingKind::Type,
                        format!("{} is not a list", kind_of(value)),
                    );
                    return;
                };
                self.length(at, items.len(), &member.constraints);
                if member.constraints.unique_items
                    && (1..items.len()).any(|i| items[..i].contains(&items[i]))
                {
                    self.push(at, FindingKind::UniqueItems, "repeats an item");
                }
                for (index, item) in items.iter().enumerate() {
                    let path = format!("{at}/{index}");
                    if item.is_null() {
                        if !list.sparse {
                            self.push(path, FindingKind::UnexpectedNull, "null in a dense list");
                        }
                    } else {
                        self.value(&path, &list.member, item);
                    }
                }
            }
            Shape::Map(map) => {
                let Some(entries) = value.as_object() else {
                    self.push(
                        at,
                        FindingKind::Type,
                        format!("{} is not a map", kind_of(value)),
                    );
                    return;
                };
                self.length(at, entries.len(), &member.constraints);
                for (key, item) in entries {
                    let path = format!("{at}/{key}");
                    self.value(
                        &format!("{path} (key)"),
                        &map.key,
                        &Value::from(key.as_str()),
                    );
                    if item.is_null() {
                        if !map.sparse {
                            self.push(path, FindingKind::UnexpectedNull, "null in a dense map");
                        }
                    } else {
                        self.value(&path, &map.value, item);
                    }
                }
            }
            Shape::Structure(structure) => match value.as_object() {
                Some(object) => self.structure(
                    at,
                    &member.target,
                    structure,
                    object,
                    None,
                    &Bindings::default(),
                ),
                None => self.push(
                    at,
                    FindingKind::Type,
                    format!("{} is not an object", kind_of(value)),
                ),
            },
            Shape::Union(union) => {
                let arm = value
                    .as_object()
                    .filter(|object| object.len() == 1)
                    .and_then(|object| object.iter().next());
                let Some((name, inner)) = arm else {
                    self.push(
                        at,
                        FindingKind::Union,
                        "not an object with exactly one member",
                    );
                    return;
                };
                let path = format!("{at}/{name}");
                match union.member(name) {
                    Some(_) if inner.is_null() => self.push(
                        path,
                        FindingKind::UnexpectedNull,
                        "a union arm is never null",
                    ),
                    Some(arm) => self.value(&path, arm, inner),
                    None => self.push(
                        path,
                        FindingKind::Union,
                        format!("not an arm of {}", member.target.name()),
                    ),
                }
            }
        }
    }

    fn simple(
        &mut self,
        at: &str,
        kind: SimpleKind,
        constraints: &Constraints,
        value: &Value,
        format: TimestampFormat,
    ) {
        let conforms = match kind {
            SimpleKind::String => value.as_str().map(|text| {
                self.length(at, text.chars().count(), constraints);
                if let Some(pattern) = &constraints.pattern {
                    let matched = match self.patterns.get(pattern) {
                        Some(regex) => regex.is_match(text),
                        None => true,
                    };
                    if !matched {
                        self.push(
                            at,
                            FindingKind::Pattern,
                            format!("does not match {pattern}"),
                        );
                    }
                }
            }),
            SimpleKind::Blob => value
                .as_str()
                .and_then(|text| STANDARD.decode(text).ok())
                .map(|bytes| self.length(at, bytes.len(), constraints)),
            SimpleKind::Boolean => value.as_bool().map(|_| ()),
            SimpleKind::Byte => {
                self.integer(at, value, i8::MIN.into(), i8::MAX.into(), constraints)
            }
            SimpleKind::Short => {
                self.integer(at, value, i16::MIN.into(), i16::MAX.into(), constraints)
            }
            SimpleKind::Integer => {
                self.integer(at, value, i32::MIN.into(), i32::MAX.into(), constraints)
            }
            SimpleKind::Long => self.integer(at, value, i64::MIN, i64::MAX, constraints),
            SimpleKind::Float | SimpleKind::Double => match value.as_str() {
                Some("NaN" | "Infinity" | "-Infinity") => Some(()),
                _ => value
                    .as_f64()
                    .map(|number| self.range(at, number, constraints)),
            },
            SimpleKind::BigInteger => {
                big(value, true).map(|number| self.range(at, number, constraints))
            }
            SimpleKind::BigDecimal => {
                big(value, false).map(|number| self.range(at, number, constraints))
            }
            SimpleKind::Timestamp => timestamp(value, format),
            SimpleKind::Document => Some(()),
        };
        if conforms.is_none() {
            self.push(
                at,
                FindingKind::Type,
                format!("{} is not a {}", kind_of(value), describe(kind, format)),
            );
        }
    }

    fn integer(
        &mut self,
        at: &str,
        value: &Value,
        min: i64,
        max: i64,
        constraints: &Constraints,
    ) -> Option<()> {
        let number = value.as_i64().filter(|n| (min..=max).contains(n))?;
        // Bounds compare as f64: exact for every modelled bound up to 2^53.
        #[allow(clippy::cast_precision_loss)]
        self.range(at, number as f64, constraints);
        Some(())
    }

    fn range(&mut self, at: &str, number: f64, constraints: &Constraints) {
        if let Some(range) = &constraints.range {
            outside(self, at, "range", number, range, Number::as_f64);
        }
    }

    pub fn length(&mut self, at: &str, length: usize, constraints: &Constraints) {
        if let Some(bounds) = &constraints.length {
            #[allow(clippy::cast_precision_loss)]
            outside(self, at, "length", length as f64, bounds, |bound| {
                Some(*bound as f64)
            });
        }
    }

    /// Members the model binds to headers, read back from their text.
    pub fn headers(&mut self, structure: &Structure, bindings: &Bindings, headers: &HeaderMap) {
        for binding in &bindings.headers {
            let Some(member) = structure.member(&binding.member) else {
                continue;
            };
            let at = format!("header {}", binding.name);
            let mut values = headers.get_all(binding.name.as_str()).iter().peekable();
            if values.peek().is_none() {
                if member.required_without_default() {
                    self.push(at, FindingKind::Header, "required and absent");
                }
                continue;
            }
            let mut text = Vec::new();
            for value in values {
                match value.to_str() {
                    Ok(value) => text.push(value),
                    Err(_) => {
                        self.push(&at, FindingKind::Header, "not text");
                        text.clear();
                        break;
                    }
                }
            }
            if text.is_empty() {
                continue;
            }
            let joined = text.join(",");
            // The binding's own format when it differs from the document's.
            let format = bindings
                .timestamp_formats
                .get(&binding.name)
                .or_else(|| bindings.timestamp_formats.get(&member.name))
                .copied();
            let base64 = bindings.header_encodings.contains_key(&member.name)
                || bindings.header_encodings.contains_key(&binding.name);
            self.header(&at, member, &joined, format, base64);
        }
    }

    fn header(
        &mut self,
        at: &str,
        member: &Member,
        text: &str,
        format: Option<TimestampFormat>,
        base64: bool,
    ) {
        match self.service.shape(&member.target) {
            Some(Shape::List(list)) => {
                // A list's items carry their own format, as in a body.
                let format = format.unwrap_or(list.member.wire_timestamp_format);
                // Frame the list as the runtime does: HTTP dates hold a comma
                // and go unquoted, so every second comma separates two; other
                // items are quoted when they hold a comma or a quote.
                let dates = format == TimestampFormat::HttpDate
                    && matches!(
                        self.service.shape(&list.member.target),
                        Some(Shape::Simple(item)) if item.kind == SimpleKind::Timestamp
                    )
                    && !text.contains('"');
                let items = if dates {
                    text::split_http_dates(text)
                } else {
                    text::split_header(text)
                };
                self.length(at, items.len(), &member.constraints);
                if member.constraints.unique_items
                    && (1..items.len()).any(|i| items[..i].contains(&items[i]))
                {
                    self.push(at, FindingKind::UniqueItems, "repeats an item");
                }
                for (index, item) in items.iter().enumerate() {
                    let path = format!("{at}/{index}");
                    let value = self.header_value(&list.member, item, format, false);
                    self.typed(&path, &list.member, &value, format);
                }
            }
            // Prefix headers spread a map over many names; not checked.
            Some(Shape::Map(_)) => {}
            _ => {
                let format = format.unwrap_or(member.wire_timestamp_format);
                let value = self.header_value(member, text, format, base64);
                self.typed(at, member, &value, format);
            }
        }
    }

    /// A header's text as the JSON value its member's kind would carry, so
    /// one set of rules checks both. Text that does not parse stays text and
    /// fails the type check.
    fn header_value(
        &self,
        member: &Member,
        text: &str,
        format: TimestampFormat,
        base64: bool,
    ) -> Value {
        let decoded;
        let text = if base64 {
            match STANDARD
                .decode(text)
                .ok()
                .and_then(|bytes| String::from_utf8(bytes).ok())
            {
                Some(value) => {
                    decoded = value;
                    decoded.as_str()
                }
                None => return Value::from(text),
            }
        } else {
            text
        };
        let kind = match self.service.shape(&member.target) {
            Some(Shape::Simple(simple)) => Some(simple.kind),
            Some(Shape::IntEnum(_)) => Some(SimpleKind::Long),
            _ => None,
        };
        let parsed = match kind {
            Some(SimpleKind::Byte | SimpleKind::Short | SimpleKind::Integer | SimpleKind::Long) => {
                text.parse::<i64>().ok().map(Value::from)
            }
            Some(SimpleKind::Float | SimpleKind::Double) => match text {
                "NaN" | "Infinity" | "-Infinity" => None,
                _ => text.parse::<f64>().ok().map(Value::from),
            },
            Some(SimpleKind::Boolean) => text.parse::<bool>().ok().map(Value::from),
            Some(SimpleKind::Timestamp) if format == TimestampFormat::EpochSeconds => {
                text.parse::<f64>().ok().map(Value::from)
            }
            _ => None,
        };
        parsed.unwrap_or_else(|| Value::from(text))
    }
}

/// `measured` against modelled `{min, max}`, either side open.
fn outside<T>(
    checker: &mut Checker<'_>,
    at: &str,
    what: &str,
    measured: f64,
    bounds: &Bounds<T>,
    read: impl Fn(&T) -> Option<f64>,
) {
    let min = bounds.min.as_ref().and_then(&read);
    let max = bounds.max.as_ref().and_then(&read);
    if min.is_some_and(|min| measured < min) || max.is_some_and(|max| measured > max) {
        let side = |bound: Option<f64>| bound.map_or(String::new(), |bound| bound.to_string());
        checker.push(
            at,
            if what == "length" {
                FindingKind::Length
            } else {
                FindingKind::Range
            },
            format!("{what} {measured} is outside {}..{}", side(min), side(max)),
        );
    }
}

/// A big number, as a JSON number or its decimal text.
fn big(value: &Value, integer: bool) -> Option<f64> {
    let number = match value {
        Value::Number(number) => number.as_f64()?,
        Value::String(text) => {
            let digits = text.strip_prefix('-').unwrap_or(text);
            let well_formed = !digits.is_empty()
                && digits.chars().all(|c| {
                    c.is_ascii_digit() || (!integer && matches!(c, '.' | 'e' | 'E' | '+' | '-'))
                });
            if !well_formed {
                return None;
            }
            text.parse::<f64>().ok()?
        }
        _ => return None,
    };
    (!integer || number.fract() == 0.0).then_some(number)
}

fn timestamp(value: &Value, format: TimestampFormat) -> Option<()> {
    match format {
        TimestampFormat::DateTime => value
            .as_str()
            .and_then(|text| chrono::DateTime::parse_from_rfc3339(text).ok())
            .map(|_| ()),
        TimestampFormat::HttpDate => value
            .as_str()
            .filter(|text| text.ends_with(" GMT"))
            .and_then(|text| chrono::DateTime::parse_from_rfc2822(text).ok())
            .map(|_| ()),
        TimestampFormat::EpochSeconds => value.as_f64().map(|_| ()),
    }
}

fn describe(kind: SimpleKind, format: TimestampFormat) -> String {
    match kind {
        SimpleKind::Timestamp => match format {
            TimestampFormat::DateTime => "date-time timestamp".into(),
            TimestampFormat::HttpDate => "http-date timestamp".into(),
            TimestampFormat::EpochSeconds => "epoch-seconds timestamp".into(),
        },
        SimpleKind::Blob => "base64 blob".into(),
        other => format!("{other:?}").to_lowercase(),
    }
}

fn kind_of(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::Bool(_) | Value::Number(_) => value.to_string(),
        Value::String(text) if text.chars().count() <= 40 => format!("{text:?}"),
        Value::String(_) => "a string".into(),
        Value::Array(_) => "an array".into(),
        Value::Object(_) => "an object".into(),
    }
}
