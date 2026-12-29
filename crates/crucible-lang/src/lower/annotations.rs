use std::collections::BTreeSet;

use crucible_ir::ShapeId;
use crucible_ir::ir::{Constraints, Deprecation, McpTool, Mutability, Sender, Shape, SimpleKind};
use serde_json::{Map as JsonMap, Value as Json};

use super::constraints::{On, on_kind};
use super::{
    Annotations, DeclRef, Lowerer, Position, builtin, decl_keyword, documentation_url, prelude,
    prelude_kind,
};
use crate::ast::{
    Annotation, Decl, Ident, Item, Key, MemberKind, MetaType, Metadata, TypeRef, Value,
};
use crate::compile::FileDiagnostic;
use crate::diagnostic::deprecated_public;
use crate::span::Span;

impl<'a> Lowerer<'a> {
    pub(super) fn annotations(
        &mut self,
        file: usize,
        annotations: &[Annotation],
        modifiers: &[Ident],
        position: Position,
    ) -> Annotations {
        let mut out = Annotations::default();
        let mut custom: Vec<(&Ident, &Metadata)> = Vec::new();
        let mut given = BTreeSet::new();
        for annotation in annotations {
            let name = annotation.name.name.as_str();
            if !given.insert(name) {
                self.error(file, annotation.span, format!("`@{name}` is given twice"));
                continue;
            }
            let member_only = matches!(
                name,
                "query" | "header" | "payload" | "token" | "mutability" | "errorReason"
            );
            if member_only && position != Position::Member {
                self.error(
                    file,
                    annotation.span,
                    format!("`@{name}` applies to members only"),
                );
                continue;
            }
            match name {
                "errorReason" => {
                    self.no_args(file, annotation);
                    out.traits
                        .insert(builtin("errorReason"), Json::Object(JsonMap::new()));
                }
                "deprecated" => {
                    let mut message = None;
                    let mut since = None;
                    for arg in &annotation.args {
                        let key = match &arg.key {
                            Some(Key::Name(key)) => key.name.as_str(),
                            _ => "",
                        };
                        let text = match &arg.value {
                            Value::Str(s) => Some(s.value.clone()),
                            _ => None,
                        };
                        match (key, text) {
                            ("message", Some(text)) => message = Some(text),
                            ("since", Some(text)) => since = Some(text),
                            _ => self.error(
                                file,
                                arg.value.span(),
                                "`@deprecated` takes `message: \"..\"` and `since: \"..\"`",
                            ),
                        }
                    }
                    // Canonical key order, so the trait value does not depend
                    // on the order the arguments were written in.
                    let mut value = JsonMap::new();
                    if let Some(message) = &message {
                        value.insert("message".into(), Json::String(message.clone()));
                    }
                    if let Some(since) = &since {
                        value.insert("since".into(), Json::String(since.clone()));
                    }
                    out.traits
                        .insert(builtin("deprecated"), Json::Object(value));
                    out.notes.deprecated = Some(Deprecation { message, since });
                }
                "since" => match annotation.args.as_slice() {
                    [arg] if arg.key.is_none() && matches!(arg.value, Value::Str(_)) => {
                        let Value::Str(s) = &arg.value else {
                            unreachable!("matched")
                        };
                        out.traits
                            .insert(builtin("since"), Json::String(s.value.clone()));
                        out.notes.since = Some(s.value.clone());
                    }
                    _ => self.error(file, annotation.span, "`@since` takes one string"),
                },
                "unstable" => {
                    self.no_args(file, annotation);
                    out.traits
                        .insert(builtin("unstable"), Json::Object(JsonMap::new()));
                    out.notes.unstable = true;
                }
                "externalDocs" => {
                    let mut value = JsonMap::new();
                    for arg in &annotation.args {
                        match (&arg.key, &arg.value) {
                            (Some(Key::Text(_)), Value::Str(url))
                                if !documentation_url(&url.value) =>
                            {
                                self.error(
                                    file,
                                    url.span,
                                    "an `@externalDocs` URL is an `http`, `https` or `mailto` URL without spaces or control characters: documentation and SDK READMEs link it as written",
                                );
                            }
                            (Some(Key::Text(name)), Value::Str(url)) => {
                                value.insert(name.value.clone(), Json::String(url.value.clone()));
                                out.notes
                                    .external_docs
                                    .insert(name.value.clone(), url.value.clone());
                            }
                            _ => self.error(
                                file,
                                arg.value.span(),
                                "`@externalDocs` takes `\"Name\" = \"https://..\"` pairs",
                            ),
                        }
                    }
                    out.traits
                        .insert(builtin("externalDocumentation"), Json::Object(value));
                }
                "query" => match annotation.args.as_slice() {
                    [] => out.query = Some(None),
                    [arg] if arg.key.is_none() && matches!(arg.value, Value::Str(_)) => {
                        let Value::Str(s) = &arg.value else {
                            unreachable!("matched")
                        };
                        out.query = Some(Some(s.value.clone()));
                    }
                    _ => self.error(
                        file,
                        annotation.span,
                        "`@query` takes an optional parameter name",
                    ),
                },
                "header" => match annotation.args.as_slice() {
                    [arg] if arg.key.is_none() && matches!(arg.value, Value::Str(_)) => {
                        let Value::Str(s) = &arg.value else {
                            unreachable!("matched")
                        };
                        out.header = Some(s.value.clone());
                    }
                    _ => self.error(
                        file,
                        annotation.span,
                        "`@header` takes the header name, such as `@header(\"X-Request-Id\")`",
                    ),
                },
                "payload" => {
                    self.no_args(file, annotation);
                    out.payload = true;
                }
                "token" => {
                    self.no_args(file, annotation);
                    out.token = true;
                }
                "mcp" => {
                    if position != Position::Operation {
                        self.error(file, annotation.span, "`@mcp` applies to operations only");
                        continue;
                    }
                    let mut tool = McpTool::default();
                    for arg in &annotation.args {
                        let key = match &arg.key {
                            Some(Key::Name(key)) => key.name.as_str(),
                            _ => "",
                        };
                        let boolean = match &arg.value {
                            Value::Ident(v) => v.name.parse::<bool>().ok(),
                            _ => None,
                        };
                        match (key, &arg.value, boolean) {
                            ("name", Value::Str(s), _) if tool.name.is_none() => {
                                tool.name = Some(s.value.clone());
                            }
                            ("title", Value::Str(s), _) if tool.title.is_none() => {
                                tool.title = Some(s.value.clone());
                            }
                            ("scope", Value::Str(s), _) if tool.scope.is_none() => {
                                tool.scope = Some(s.value.clone());
                            }
                            ("destructive", _, Some(value)) if tool.destructive.is_none() => {
                                tool.destructive = Some(value);
                            }
                            ("openWorld", _, Some(value)) if tool.open_world.is_none() => {
                                tool.open_world = Some(value);
                            }
                            _ => self.error(file, arg.value.span(), "`@mcp` takes each argument at most once: strings `name`, `title`, `scope` and booleans `destructive`, `openWorld`"),
                        }
                    }
                    out.mcp = Some(tool);
                }
                // Decision 81; `crucible_ir::validate` checks the operation
                // is anonymous and the member a request header.
                "sender" => {
                    if position != Position::Operation {
                        self.error(
                            file,
                            annotation.span,
                            format!(
                                "`@sender` applies to an operation, not to a {}",
                                position.target()
                            ),
                        );
                        continue;
                    }
                    const FORM: &str = "`@sender` takes who sends the request and the input member that carries its signature: `@sender(\"Stripe\", signature: signature)`";
                    let mut name = None;
                    let mut signature = None;
                    let mut wrong = false;
                    for arg in &annotation.args {
                        match (&arg.key, &arg.value) {
                            (None, Value::Str(text)) if name.is_none() => {
                                name = Some(text.value.clone());
                            }
                            (Some(Key::Name(key)), Value::Ident(member))
                                if key.name == "signature" && signature.is_none() =>
                            {
                                signature = Some(member.name.clone());
                            }
                            _ => {
                                wrong = true;
                                self.error(file, arg.value.span(), FORM);
                            }
                        }
                    }
                    match (name, signature) {
                        (Some(name), Some(signature)) => {
                            out.sender = Some(Sender { name, signature });
                        }
                        _ if !wrong => self.error(file, annotation.span, FORM),
                        _ => {}
                    }
                }
                // Read with the service's roles (`lower::roles`).
                "roleTypes" | "scopeTypes" => {
                    if position != Position::Shape("enum") {
                        let what = if name == "roleTypes" { "role" } else { "scope" };
                        self.error(
                            file,
                            annotation.span,
                            format!("`@{name}` applies to an enum: the wire enum of the service's {what} values"),
                        );
                    }
                }
                // Its arguments are read with the service's permissions.
                "permissionTypes" => {
                    if position != Position::Shape("enum") {
                        self.error(
                            file,
                            annotation.span,
                            "`@permissionTypes` applies to an enum: the wire enum of resource types a grant names",
                        );
                    }
                }
                // Read where they apply (`lower::permissions`); anywhere
                // else they are misplaced, never metadata, which cannot
                // take a built-in's name.
                "authorizationName" | "permissionOnly" | "notGrantable" | "aliasOf" => {
                    let target = if name == "authorizationName" {
                        "a resource that declares permissions"
                    } else {
                        "a `permission` entry of a resource"
                    };
                    self.error(
                        file,
                        annotation.span,
                        format!(
                            "`@{name}` applies to {target}, not to a {}",
                            position.target()
                        ),
                    );
                }
                "mutability" => {
                    let value = match annotation.args.as_slice() {
                        [arg] if arg.key.is_none() => match &arg.value {
                            Value::Ident(ident) => match ident.name.as_str() {
                                "full" => Some(Mutability::Full),
                                "create" => Some(Mutability::Create),
                                "createAndRead" => Some(Mutability::CreateAndRead),
                                "read" => Some(Mutability::Read),
                                "write" => Some(Mutability::Write),
                                _ => None,
                            },
                            _ => None,
                        },
                        _ => None,
                    };
                    match value {
                        Some(value) => out.mutability = Some(value),
                        None => self.error(
                            file,
                            annotation.span,
                            "`@mutability` is one of full, create, createAndRead, read, write",
                        ),
                    }
                }
                _ => {
                    let Some(decl) = self.decl(name) else {
                        self.error(
                            file,
                            annotation.name.span,
                            format!("unknown annotation `@{name}`; declare it with `metadata {name} on {}`", position.target()),
                        );
                        continue;
                    };
                    let Decl::Metadata(metadata) = &decl.item.decl else {
                        self.error(
                            file,
                            annotation.name.span,
                            format!("`{name}` is not a metadata key"),
                        );
                        continue;
                    };
                    let targets: Vec<String> = metadata
                        .targets
                        .iter()
                        .map(|words| {
                            words
                                .iter()
                                .map(|w| w.name.as_str())
                                .collect::<Vec<_>>()
                                .join(" ")
                        })
                        .collect();
                    if !targets.iter().any(|target| target == position.target()) {
                        self.error(
                            file,
                            annotation.span,
                            format!(
                                "`@{name}` applies to {}, not to a {}",
                                targets.join(", "),
                                position.target()
                            ),
                        );
                        continue;
                    }
                    let value = self.metadata_value(file, annotation, metadata);
                    // Source-only metadata is for the compiler and rules; the
                    // runtime never sees it (decision 43). It stays in the
                    // IR until the rules have run, and `compile` removes it.
                    out.traits.insert(self.ref_id(name), value);
                    custom.push((&annotation.name, metadata));
                }
            }
        }
        // A key may conflict with another key or with a modifier.
        // `public` and `anonymous` are one modifier under two spellings, so
        // a key that conflicts with either conflicts with both.
        let present: BTreeSet<&str> = annotations
            .iter()
            .map(|a| a.name.name.as_str())
            .chain(modifiers.iter().flat_map(|m| match m.name.as_str() {
                "public" | "anonymous" => vec!["public", "anonymous"],
                name => vec![name],
            }))
            .collect();
        for (name, metadata) in custom {
            for conflict in &metadata.conflicts {
                if present.contains(conflict.name.as_str()) {
                    self.error(
                        file,
                        name.span,
                        format!("`@{}` conflicts with `{}`", name.name, conflict.name),
                    );
                }
            }
        }
        out
    }

    /// Decisions 43 and 44, once per metadata declaration rather than at
    /// every use: targets, conflicts, retention, the value type, and no
    /// shadowing of a built-in annotation, which would always win.
    pub(super) fn check_metadata(&mut self) {
        const TARGETS: &[&str] = &[
            "service",
            "resource",
            "operation",
            "structure",
            "union",
            "error",
            "enum",
            "scalar",
            "list",
            "map",
            "member",
            "enum value",
        ];
        const BUILT_IN: &[&str] = &[
            "errorReason",
            "deprecated",
            "since",
            "unstable",
            "externalDocs",
            "query",
            "header",
            "payload",
            "token",
            "mutability",
            "sender",
            "mcp",
            "permissionTypes",
            "authorizationName",
            "permissionOnly",
            "notGrantable",
            "aliasOf",
            "roleTypes",
            "scopeTypes",
        ];
        // Modifier names are valid conflict operands, not reserved
        // metadata names: custom annotations use a distinct `@` spelling.
        const MODIFIERS: &[&str] = &[
            "internal",
            "sensitive",
            "strict",
            "readonly",
            "idempotent",
            "anonymous",
            "public",
            "sparse",
            "clearable",
        ];
        let decls: Vec<DeclRef<'a>> = self.decls.values().copied().collect();
        let mut types = Vec::new();
        for decl in &decls {
            let Decl::Metadata(metadata) = &decl.item.decl else {
                continue;
            };
            let file = decl.file;
            let name = &metadata.name;
            if BUILT_IN.contains(&name.name.as_str()) {
                self.error(
                    file,
                    name.span,
                    format!(
                        "`@{}` is a built-in annotation; a metadata key cannot take its name",
                        name.name
                    ),
                );
            }
            let mut targets = BTreeSet::new();
            for words in &metadata.targets {
                let target = words
                    .iter()
                    .map(|w| w.name.as_str())
                    .collect::<Vec<_>>()
                    .join(" ");
                let span = words.first().map_or(name.span, |w| w.span);
                if !TARGETS.contains(&target.as_str()) {
                    self.error(
                        file,
                        span,
                        format!(
                            "`{target}` is not a metadata target; targets are {}",
                            TARGETS.join(", ")
                        ),
                    );
                } else if !targets.insert(target.clone()) {
                    self.error(file, span, format!("`{target}` is listed twice"));
                }
            }
            for conflict in &metadata.conflicts {
                let known = MODIFIERS.contains(&conflict.name.as_str())
                    || BUILT_IN.contains(&conflict.name.as_str())
                    || matches!(
                        self.decl(&conflict.name).map(|d| &d.item.decl),
                        Some(Decl::Metadata(_))
                    );
                if conflict.name == name.name {
                    self.error(
                        file,
                        conflict.span,
                        "a metadata key cannot conflict with itself",
                    );
                } else if !known {
                    self.error(
                        file,
                        conflict.span,
                        format!(
                            "`{}` is not a metadata key, built-in annotation or modifier",
                            conflict.name
                        ),
                    );
                } else if conflict.name == "public" && self.decl("public").is_none() {
                    self.diagnostics.push(FileDiagnostic {
                        file: Some(file),
                        diagnostic: deprecated_public(conflict.span, "in `conflicts`"),
                    });
                }
            }
            if let Some(retention) = &metadata.retention
                && !matches!(retention.name.as_str(), "source" | "runtime")
            {
                self.error(file, retention.span, "retention is `source` or `runtime`");
            }
            match &metadata.ty {
                Some(MetaType::Enum(values)) => {
                    let mut seen = BTreeSet::new();
                    for value in values {
                        if !seen.insert(value.name.name.as_str()) {
                            self.error(
                                file,
                                value.name.span,
                                format!("`{}` is listed twice", value.name.name),
                            );
                        }
                    }
                }
                Some(MetaType::Type(ty)) => {
                    let Some(id) = self.resolve_type(file, &ty.name) else {
                        continue;
                    };
                    if !self.metadata_type(&id, true) {
                        self.error(
                            file,
                            ty.name.span,
                            "a metadata value is a scalar, an enum or a structure of those (decision 44)",
                        );
                    }
                    self.constraint_block(file, &ty.constraints);
                    let on = match prelude(&ty.name.name) {
                        Some((_, kind)) => on_kind(kind),
                        None => On::Other,
                    };
                    if prelude(&ty.name.name).is_some() {
                        self.check_constraints(file, &ty.constraints, on, true);
                    }
                    self.named_types.insert(id.clone());
                    types.push(id);
                }
                None => {}
            }
        }
        // Lower the value types for checking values against, apart from the
        // service's shapes: their problems are reported where they are
        // declared, and a type used only by metadata adds no requirement.
        let requirements = self.requirements.clone();
        let reported = self.diagnostics.len();
        let unplaced = std::mem::take(&mut self.unplaced);
        for id in types {
            self.visit(&id);
        }
        self.diagnostics.truncate(reported);
        self.unplaced = unplaced;
        self.requirements = requirements;
        self.meta_shapes = std::mem::take(&mut self.shapes);
    }

    /// Decision 44: a scalar, an enum, or (at the top) a structure of those.
    fn metadata_type(&self, id: &ShapeId, top: bool) -> bool {
        if id.is_prelude() {
            return prelude_kind(id.name()).is_some_and(|kind| kind != SimpleKind::Document);
        }
        match self.decl(id.name()).map(|d| &d.item.decl) {
            Some(Decl::Scalar(s)) => s.kind.name != "document",
            Some(Decl::Enum(_)) => true,
            Some(Decl::Structure(s)) if top => s.members.iter().all(|member| match &member.kind {
                MemberKind::Field { ty: Some(ty), .. } => {
                    let id = match prelude(&ty.name.name) {
                        Some((name, _)) => builtin(name),
                        None => self.ref_id(&ty.name.name),
                    };
                    self.metadata_type(&id, false)
                }
                _ => false,
            }),
            _ => false,
        }
    }

    /// A metadata value against its declared type and constraints.
    fn check_metadata_value(
        &mut self,
        file: usize,
        span: Span,
        name: &str,
        ty: &TypeRef,
        value: &Json,
    ) {
        let id = match prelude(&ty.name.name) {
            Some((prelude, _)) => builtin(prelude),
            None => self.ref_id(&ty.name.name),
        };
        if !self.meta_shapes.contains_key(&id) {
            // The declaration's own problem, already reported.
            return;
        }
        // Constraint problems were reported with the declaration.
        let reported = self.diagnostics.len();
        let own = self.constraint_block(file, &ty.constraints);
        self.diagnostics.truncate(reported);
        let mut constraints = match self.meta_shapes.get(&id) {
            Some(Shape::Simple(s)) => s.constraints.clone(),
            _ => Constraints::default(),
        };
        if own.constraints.length.is_some() {
            constraints.length = own.constraints.length;
        }
        if own.constraints.range.is_some() {
            constraints.range = own.constraints.range;
        }
        if own.constraints.pattern.is_some() {
            constraints.pattern = own.constraints.pattern;
        }
        let what = format!("the value of `@{name}`");
        for problem in
            crucible_ir::validate::value(&self.meta_shapes, &what, &id, &constraints, value)
        {
            self.error(file, span, problem);
        }
    }

    fn no_args(&mut self, file: usize, annotation: &Annotation) {
        if !annotation.args.is_empty() {
            let name = &annotation.name.name;
            self.error(
                file,
                annotation.span,
                format!("`@{name}` takes no arguments"),
            );
        }
    }

    fn metadata_value(
        &mut self,
        file: usize,
        annotation: &Annotation,
        metadata: &Metadata,
    ) -> Json {
        let name = &annotation.name.name;
        match (&metadata.ty, annotation.args.as_slice()) {
            (None, []) => Json::Object(JsonMap::new()),
            (None, _) => {
                self.error(file, annotation.span, format!("`@{name}` takes no value"));
                Json::Object(JsonMap::new())
            }
            (Some(_), []) => {
                self.error(file, annotation.span, format!("`@{name}` needs a value"));
                Json::Null
            }
            (Some(MetaType::Enum(values)), [arg]) if arg.key.is_none() => {
                let given = match &arg.value {
                    Value::Ident(ident) => Some(ident.name.clone()),
                    Value::Str(s) => Some(s.value.clone()),
                    _ => None,
                };
                match given {
                    Some(given) if values.iter().any(|v| v.name.name == given) => {
                        Json::String(given)
                    }
                    _ => {
                        let allowed: Vec<&str> =
                            values.iter().map(|v| v.name.name.as_str()).collect();
                        self.error(
                            file,
                            arg.value.span(),
                            format!("`@{name}` is one of {}", allowed.join(", ")),
                        );
                        Json::Null
                    }
                }
            }
            (Some(MetaType::Type(ty)), [arg]) if arg.key.is_none() => {
                let json = self.json(file, &arg.value);
                self.check_metadata_value(file, arg.value.span(), name, ty, &json);
                json
            }
            (Some(ty), args) => {
                let mut map = JsonMap::new();
                for arg in args {
                    match &arg.key {
                        Some(Key::Name(key)) => {
                            let value = self.json(file, &arg.value);
                            if map.insert(key.name.clone(), value).is_some() {
                                self.error(
                                    file,
                                    key.span,
                                    format!("`{}` is given twice", key.name),
                                );
                            }
                        }
                        _ => self.error(
                            file,
                            arg.value.span(),
                            format!("`@{name}` takes one value or `key: value` pairs"),
                        ),
                    }
                }
                let map = Json::Object(map);
                if let MetaType::Type(ty) = ty {
                    self.check_metadata_value(file, annotation.span, name, ty, &map);
                }
                map
            }
        }
    }
}

impl<'a> Lowerer<'a> {
    /// Modifiers on a declaration: each position accepts its own.
    pub(super) fn modifiers(
        &mut self,
        file: usize,
        item: &Item,
        allowed: &[&str],
    ) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for modifier in &item.modifiers {
            if allowed.contains(&modifier.name.as_str()) {
                out.insert(modifier.name.clone());
            } else {
                let keyword = decl_keyword(&item.decl);
                self.error(
                    file,
                    modifier.span,
                    format!("`{}` does not apply to a {keyword}", modifier.name),
                );
            }
        }
        out
    }
}
