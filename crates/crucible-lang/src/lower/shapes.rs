use std::collections::BTreeSet;

use crucible_ir::ir::{
    Constraints, DocNotes, Enum, EnumValue as IrEnumValue, Fault, IntEnum, IntEnumValue, List, Map,
    Member as IrMember, Retryable, Shape, Simple, SimpleKind, Structure as IrStructure,
    TimestampFormat, Traits,
};
use crucible_ir::{Feature, ShapeId};
use serde_json::{Map as JsonMap, Value as Json};

use super::constraints::{On, on_kind};
use super::{
    BodySource, DeclRef, Lowerer, MemberContext, Pending, Position, Site, builtin, prelude,
    prelude_kind,
};
use crate::ast::{BodyKind, Decl, EnumValue, ErrorEntry, Item, Value};

impl<'a> Lowerer<'a> {
    pub(super) fn visit(&mut self, id: &ShapeId) {
        if self.shapes.contains_key(id) {
            return;
        }
        // A shape reached again while it is lowered: recursion, which the
        // IR records by target id; `pending` answers what its referrers ask.
        if self.visiting.contains(id) {
            return;
        }
        self.visiting.insert(id.clone());
        if let Some(decl) = self.decl(id.name()) {
            match decl.item.decl {
                Decl::Structure(_) => {
                    self.pending.insert(id.clone(), Pending::Structure);
                }
                Decl::Union(_) => {
                    self.pending.insert(id.clone(), Pending::Union);
                }
                _ => {}
            }
        }
        let shape = if id.is_prelude() {
            self.prelude_shape(id)
        } else if let Some(body) = self.bodies.get(id).cloned() {
            self.locate(id.clone(), body.file, body.body.span);
            Some(self.body_shape(id, &body))
        } else if let Some(decl) = self.decl(id.name()) {
            self.locate(id.clone(), decl.file, decl.item.span);
            self.item_shape(id, decl)
        } else {
            None
        };
        self.visiting.remove(id);
        self.pending.remove(id);
        if let Some(shape) = shape {
            self.shapes.insert(id.clone(), shape);
        }
    }

    fn prelude_shape(&mut self, id: &ShapeId) -> Option<Shape> {
        if id.name() == "Unit" {
            return Some(Shape::Unit { internal: false });
        }
        let kind = prelude_kind(id.name())?;
        self.kind_requirements(id, kind);
        Some(Shape::Simple(Simple {
            internal: false,
            sensitive: false,
            kind,
            constraints: Constraints::default(),
            timestamp_format: None,
            docs: None,
            notes: DocNotes::default(),
            traits: Traits::new(),
        }))
    }

    fn kind_requirements(&mut self, id: &ShapeId, kind: SimpleKind) {
        match kind {
            SimpleKind::BigInteger => self.require(id, Feature::BigInteger, builtin("BigInteger")),
            SimpleKind::BigDecimal => self.require(id, Feature::BigDecimal, builtin("BigDecimal")),
            _ => {}
        }
    }

    /// Shape-level traits shared by every declaration: annotations,
    /// documentation and the `internal`/`sensitive` modifiers.
    fn shape_traits(
        &mut self,
        file: usize,
        item: &Item,
        keyword: &'static str,
        modifiers: &BTreeSet<String>,
    ) -> (Traits, DocNotes, Option<String>) {
        let annotations = self.annotations(
            file,
            &item.annotations,
            &item.modifiers,
            Position::Shape(keyword),
        );
        let mut traits = annotations.traits;
        let docs = self.doc(file, item.doc.as_ref());
        if let Some(docs) = &docs {
            traits.insert(builtin("documentation"), Json::String(docs.clone()));
        }
        for modifier in ["internal", "sensitive"] {
            if modifiers.contains(modifier) {
                traits.insert(builtin(modifier), Json::Object(JsonMap::new()));
            }
        }
        (traits, annotations.notes, docs)
    }

    fn item_shape(&mut self, id: &ShapeId, decl: DeclRef<'a>) -> Option<Shape> {
        let file = decl.file;
        let item = decl.item;
        Some(match &item.decl {
            Decl::Scalar(scalar) => {
                let modifiers = self.modifiers(file, item, &["internal", "sensitive"]);
                let (mut traits, notes, docs) = self.shape_traits(file, item, "scalar", &modifiers);
                let Some((_, kind)) = prelude(&scalar.kind.name) else {
                    self.error(file, scalar.kind.span, "unknown scalar kind");
                    return None;
                };
                self.kind_requirements(id, kind);
                let info = self.constraint_block(file, &scalar.constraints);
                self.check_constraints(file, &scalar.constraints, on_kind(kind), false);
                traits.extend(info.traits);
                Shape::Simple(Simple {
                    internal: modifiers.contains("internal"),
                    sensitive: modifiers.contains("sensitive"),
                    kind,
                    constraints: info.constraints,
                    timestamp_format: info.format,
                    docs,
                    notes,
                    traits,
                })
            }
            Decl::Enum(enumeration) => {
                let modifiers = self.modifiers(file, item, &["internal", "sensitive"]);
                let (traits, notes, docs) = self.shape_traits(file, item, "enum", &modifiers);
                let integer = match &enumeration.base {
                    None => false,
                    Some(base) if base.name == "integer" => true,
                    Some(base) => {
                        self.error(file, base.span, "an enum is a string enum or `: integer`");
                        false
                    }
                };
                let mut names = BTreeSet::new();
                for value in &enumeration.values {
                    if !names.insert(value.name.name.as_str()) {
                        self.error(
                            file,
                            value.name.span,
                            format!("enum value `{}` is declared twice", value.name.name),
                        );
                    }
                }
                if integer {
                    self.require(id, Feature::IntEnum, builtin("IntEnum"));
                    let mut seen = BTreeSet::new();
                    let mut values = Vec::new();
                    for value in &enumeration.values {
                        if let Some(lowered) = self.int_enum_value(file, id, value) {
                            if !seen.insert(lowered.value) {
                                self.error(
                                    file,
                                    value.span,
                                    format!("enum value {} appears twice", lowered.value),
                                );
                            }
                            values.push(lowered);
                        }
                    }
                    Shape::IntEnum(IntEnum {
                        internal: modifiers.contains("internal"),
                        sensitive: modifiers.contains("sensitive"),
                        values,
                        docs,
                        notes,
                        traits,
                    })
                } else {
                    let mut seen = BTreeSet::new();
                    let mut values = Vec::new();
                    for value in &enumeration.values {
                        let lowered = self.enum_value(file, id, value);
                        if !seen.insert(lowered.value.clone()) {
                            self.error(
                                file,
                                value.span,
                                format!("enum value {:?} appears twice", lowered.value),
                            );
                        }
                        values.push(lowered);
                    }
                    Shape::Enum(Enum {
                        internal: modifiers.contains("internal"),
                        sensitive: modifiers.contains("sensitive"),
                        values,
                        docs,
                        notes,
                        traits,
                    })
                }
            }
            Decl::List(list) => {
                let modifiers = self.modifiers(file, item, &["internal", "sensitive", "sparse"]);
                let (mut traits, notes, docs) = self.shape_traits(file, item, "list", &modifiers);
                // Its own constraints first: a member reaching this list
                // again (recursion) reads them while it is pending.
                let info = self.constraint_block(file, &list.constraints);
                self.check_constraints(file, &list.constraints, On::List, false);
                self.pending
                    .insert(id.clone(), Pending::List(info.constraints.clone()));
                let target = self.resolve_type(file, &list.member)?;
                let member = self.collection_member(id, "member", &target);
                traits.extend(info.traits);
                if modifiers.contains("sparse") {
                    self.require(id, Feature::Sparse, builtin("sparse"));
                }
                Shape::List(List {
                    internal: modifiers.contains("internal"),
                    sensitive: modifiers.contains("sensitive"),
                    sparse: modifiers.contains("sparse"),
                    member,
                    constraints: info.constraints,
                    docs,
                    notes,
                    traits,
                })
            }
            Decl::Map(map) => {
                let modifiers = self.modifiers(file, item, &["internal", "sensitive", "sparse"]);
                let (mut traits, notes, docs) = self.shape_traits(file, item, "map", &modifiers);
                let info = self.constraint_block(file, &map.constraints);
                self.check_constraints(file, &map.constraints, On::Map, false);
                self.pending
                    .insert(id.clone(), Pending::Map(info.constraints.clone()));
                let key = self.resolve_type(file, &map.key)?;
                let value = self.resolve_type(file, &map.value)?;
                self.visit(&key);
                if !matches!(self.on_shape(&key), On::Text | On::StringEnum) {
                    self.error(
                        file,
                        map.key.span,
                        "a map key is a string or a string enum: JSON object keys are text",
                    );
                }
                let key = self.collection_member(id, "key", &key);
                let value = self.collection_member(id, "value", &value);
                traits.extend(info.traits);
                if modifiers.contains("sparse") {
                    self.require(id, Feature::Sparse, builtin("sparse"));
                }
                Shape::Map(Map {
                    internal: modifiers.contains("internal"),
                    sensitive: modifiers.contains("sensitive"),
                    sparse: modifiers.contains("sparse"),
                    key,
                    value,
                    constraints: info.constraints,
                    docs,
                    notes,
                    traits,
                })
            }
            Decl::Structure(structure) => {
                let modifiers = self.modifiers(file, item, &["internal", "sensitive", "strict"]);
                let (mut traits, notes, docs) =
                    self.shape_traits(file, item, "structure", &modifiers);
                if modifiers.contains("strict") {
                    traits.insert(
                        ShapeId::new("crucible.protocols", "strict"),
                        Json::Object(JsonMap::new()),
                    );
                }
                let resource = structure.resource.as_ref().and_then(|resource| {
                    match self.decl(&resource.name).map(|d| &d.item.decl) {
                        Some(Decl::Resource(_)) => Some(resource.name.as_str()),
                        _ => {
                            self.error(
                                file,
                                resource.span,
                                format!("`{}` is not a resource", resource.name),
                            );
                            None
                        }
                    }
                });
                let others: Vec<&str> = resource
                    .map_or_else(Vec::new, |first| self.view_siblings(file, structure, first));
                let context = MemberContext {
                    owner: id,
                    resource,
                    also: &others,
                    union: false,
                    labels: &[],
                    site: Site::Structure,
                    included: false,
                    collection: false,
                    role: None,
                    view: resource.is_some(),
                };
                let members = self.members(file, &structure.members, context);
                Shape::Structure(IrStructure {
                    internal: modifiers.contains("internal"),
                    sensitive: modifiers.contains("sensitive"),
                    strict: modifiers.contains("strict"),
                    input: false,
                    members,
                    error: None,
                    docs,
                    notes,
                    traits,
                })
            }
            Decl::Union(union) => {
                let modifiers = self.modifiers(file, item, &["internal", "sensitive"]);
                let (traits, notes, docs) = self.shape_traits(file, item, "union", &modifiers);
                let context = MemberContext {
                    owner: id,
                    resource: None,
                    also: &[],
                    union: true,
                    labels: &[],
                    site: Site::Nested,
                    included: false,
                    collection: false,
                    role: None,
                    view: false,
                };
                let members = self.members(file, &union.members, context);
                Shape::Union(IrStructure {
                    internal: modifiers.contains("internal"),
                    sensitive: modifiers.contains("sensitive"),
                    strict: false,
                    input: false,
                    members,
                    error: None,
                    docs,
                    notes,
                    traits,
                })
            }
            Decl::Error(error) => {
                let modifiers = self.modifiers(file, item, &["internal", "sensitive"]);
                let (mut traits, notes, docs) = self.shape_traits(file, item, "error", &modifiers);
                let mut status = None;
                let mut retry = None;
                let mut members = Vec::new();
                for entry in &error.entries {
                    match entry {
                        ErrorEntry::Status(literal) if status.is_some() => {
                            self.error(file, literal.span, "an error has one `status`");
                        }
                        ErrorEntry::Retryable { span, .. } if retry.is_some() => {
                            self.error(file, *span, "an error is `retryable` once");
                        }
                        ErrorEntry::Status(literal) => match literal.text.parse::<u16>() {
                            Ok(code) if (400..=599).contains(&code) => status = Some(code),
                            _ => self.error(
                                file,
                                literal.span,
                                "an error status is a 4xx or 5xx HTTP status code",
                            ),
                        },
                        ErrorEntry::Retryable {
                            throttling,
                            reasons,
                            span,
                        } => {
                            retry = Some((*throttling, reasons.as_deref(), *span));
                        }
                        ErrorEntry::Member(member) => members.push(member.clone()),
                    }
                }
                let Some(status) = status else {
                    self.error(
                        file,
                        error.name.span,
                        "an error needs a `status`, such as `status 404`",
                    );
                    return None;
                };
                let fault = if status >= 500 {
                    Fault::Server
                } else {
                    Fault::Client
                };
                traits.insert(
                    builtin("error"),
                    Json::String(
                        if fault == Fault::Server {
                            "server"
                        } else {
                            "client"
                        }
                        .into(),
                    ),
                );
                traits.insert(builtin("httpError"), Json::Number(status.into()));
                let retryable = retry.and_then(|(throttling, reasons, _)| {
                    reasons.is_none().then_some(Retryable { throttling })
                });
                if let Some(retryable) = retryable {
                    let mut value = JsonMap::new();
                    if retryable.throttling {
                        value.insert("throttling".into(), Json::Bool(true));
                    }
                    traits.insert(builtin("retryable"), Json::Object(value));
                }
                let context = MemberContext {
                    owner: id,
                    resource: None,
                    also: &[],
                    union: false,
                    labels: &[],
                    site: Site::Error,
                    included: false,
                    collection: false,
                    role: None,
                    view: false,
                };
                let members = self.members(file, &members, context);
                let mut info = self.error_info(id, &members, fault, status, retryable);
                if let Some((throttling, Some(reasons), span)) = retry {
                    info.retryable_reasons =
                        self.retryable_reasons(file, &members, &info, reasons, span, throttling);
                }
                Shape::Structure(IrStructure {
                    internal: modifiers.contains("internal"),
                    sensitive: modifiers.contains("sensitive"),
                    strict: false,
                    input: false,
                    members,
                    error: Some(info),
                    docs,
                    notes,
                    traits,
                })
            }
            _ => return None,
        })
    }

    /// `internal` is the one modifier an enum value takes (decision 19):
    /// sensitivity belongs to the whole enum, since a value's name is public.
    fn enum_value_internal(&mut self, file: usize, value: &EnumValue) -> bool {
        let mut internal = false;
        for modifier in &value.modifiers {
            if modifier.name == "internal" {
                internal = true;
            } else {
                self.error(
                    file,
                    modifier.span,
                    format!(
                        "`{}` does not apply to an enum value; only `internal` does",
                        modifier.name
                    ),
                );
            }
        }
        internal
    }

    fn enum_value(&mut self, file: usize, id: &ShapeId, value: &EnumValue) -> IrEnumValue {
        let internal = self.enum_value_internal(file, value);
        let annotations = self.annotations(
            file,
            &value.annotations,
            &value.modifiers,
            Position::EnumValue,
        );
        let wire = match &value.value {
            None => value.name.name.clone(),
            Some(Value::Str(s)) => s.value.clone(),
            Some(other) => {
                self.error(file, other.span(), "a string enum value is a string");
                value.name.name.clone()
            }
        };
        self.locate(id.with_member(&value.name.name), file, value.span);
        IrEnumValue {
            internal,
            name: value.name.name.clone(),
            value: wire,
            docs: self.doc(file, value.doc.as_ref()),
            notes: annotations.notes,
            traits: annotations.traits,
        }
    }

    fn int_enum_value(
        &mut self,
        file: usize,
        id: &ShapeId,
        value: &EnumValue,
    ) -> Option<IntEnumValue> {
        let internal = self.enum_value_internal(file, value);
        let annotations = self.annotations(
            file,
            &value.annotations,
            &value.modifiers,
            Position::EnumValue,
        );
        let number = match &value.value {
            Some(Value::Number(n)) => n.text.parse::<i32>().ok(),
            _ => None,
        };
        let Some(number) = number else {
            self.error(
                file,
                value.span,
                "an integer enum value needs `= <32-bit integer>`",
            );
            return None;
        };
        self.locate(id.with_member(&value.name.name), file, value.span);
        Some(IntEnumValue {
            internal,
            name: value.name.name.clone(),
            value: number,
            docs: self.doc(file, value.doc.as_ref()),
            notes: annotations.notes,
            traits: annotations.traits,
        })
    }

    pub(super) fn body_shape(&mut self, id: &ShapeId, source: &BodySource<'a>) -> Shape {
        let file = source.file;
        let mut traits = Traits::new();
        let marker = match source.body.kind {
            BodyKind::Input => "input",
            BodyKind::Output => "output",
        };
        traits.insert(builtin(marker), Json::Object(JsonMap::new()));
        let mut strict = false;
        for modifier in &source.body.modifiers {
            if modifier.name == "strict" && source.body.kind == BodyKind::Input {
                strict = true;
                traits.insert(
                    ShapeId::new("crucible.protocols", "strict"),
                    Json::Object(JsonMap::new()),
                );
            } else {
                self.error(
                    file,
                    modifier.span,
                    format!(
                        "`{}` does not apply here; only an input can be `strict`",
                        modifier.name
                    ),
                );
            }
        }
        let attachment = source.operation.attachment.as_ref();
        let resource = attachment.map(|a| a.resource.name.as_str());
        let input = source.body.kind == BodyKind::Input;
        let labels: &[String] = if input { &source.labels } else { &[] };
        let context = MemberContext {
            owner: id,
            resource,
            also: &[],
            union: false,
            labels,
            site: if input { Site::Input } else { Site::Output },
            included: false,
            collection: input
                && attachment.is_some_and(|a| {
                    a.collection || matches!(a.role.name.as_str(), "creates" | "lists")
                }),
            role: attachment.map(|a| a.role.name.as_str()),
            view: false,
        };
        let extras = self
            .template_extras
            .get(&(source.operation.name.name.clone(), source.body.kind))
            .cloned();
        let members = self.members_extended(
            file,
            &source.body.members,
            context,
            extras
                .as_ref()
                .map(|(role, bodies)| (*role, bodies.as_slice())),
            source.operation.name.span,
        );
        let docs = self.doc(file, source.body.doc.as_ref());
        if let Some(docs) = &docs {
            traits.insert(builtin("documentation"), Json::String(docs.clone()));
        }
        Shape::Structure(IrStructure {
            internal: false,
            sensitive: false,
            strict,
            input: source.body.kind == BodyKind::Input,
            members,
            error: None,
            docs,
            notes: DocNotes::default(),
            traits,
        })
    }

    fn collection_member(&mut self, owner: &ShapeId, name: &str, target: &ShapeId) -> IrMember {
        self.visit(target);
        let constraints = self.constraints_of(target);
        let explicit = self.explicit_format(target);
        IrMember {
            clearable: false,
            internal: false,
            sensitive: false,
            name: name.to_owned(),
            target: target.clone(),
            required: false,
            default: None,
            wire_default: None,
            idempotency_token: false,
            mutability: None,
            constraints,
            timestamp_format: None,
            wire_timestamp_format: explicit.unwrap_or_else(|| {
                self.protocol.member_timestamp_format(
                    &Traits::new(),
                    self.http_inputs.contains(owner),
                    self.http_outputs.contains(owner),
                )
            }),
            docs: None,
            notes: DocNotes::default(),
            traits: Traits::new(),
        }
    }

    pub(super) fn constraints_of(&self, id: &ShapeId) -> Constraints {
        match (self.shapes.get(id), self.pending.get(id)) {
            (Some(Shape::Simple(s)), _) => s.constraints.clone(),
            (Some(Shape::List(l)), _) => l.constraints.clone(),
            (Some(Shape::Map(m)), _) => m.constraints.clone(),
            (None, Some(Pending::List(c) | Pending::Map(c))) => c.clone(),
            _ => Constraints::default(),
        }
    }

    pub(super) fn explicit_format(&self, id: &ShapeId) -> Option<TimestampFormat> {
        match self.shapes.get(id) {
            Some(Shape::Simple(s)) => s.timestamp_format,
            _ => None,
        }
    }
}
