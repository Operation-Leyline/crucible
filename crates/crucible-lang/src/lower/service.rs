use std::collections::{BTreeMap, BTreeSet};

use crucible_ir::ir::{AuthScheme, Operation as IrOperation, Service};
use crucible_ir::{Protocol, ProtocolSettings, ShapeId};
use serde_json::{Map as JsonMap, Value as Json};

use super::{DeclRef, Lowerer, Position, builtin, decl_name, is_type, roles};
use crate::ast::{ClauseValue, Decl, Ident, Resource, Value};

impl<'a> Lowerer<'a> {
    fn resolve_export_roots(&mut self, names: &[String]) -> Vec<ShapeId> {
        let mut roots = BTreeSet::new();
        for name in names {
            let absolute = if name.contains('#') {
                name.clone()
            } else {
                format!("exports#{name}")
            };
            let Ok(parsed) = absolute.parse::<ShapeId>() else {
                self.package_error(format!("[model].exports: invalid shape root {name:?}"));
                continue;
            };
            if parsed.member().is_some() {
                self.package_error(format!(
                    "[model].exports: a root names a shape, not a member: {name:?}"
                ));
                continue;
            }
            let candidates: Vec<ShapeId> = self
                .export_candidates
                .get(parsed.name())
                .into_iter()
                .flatten()
                .filter(|id| !name.contains('#') || *id == &parsed)
                .cloned()
                .collect();
            match candidates.as_slice() {
                [id] => {
                    roots.insert(id.clone());
                }
                [] => self.package_error(format!(
                    "[model].exports: unknown shape root {name:?}; export a declared named type"
                )),
                _ => self.package_error(format!(
                    "[model].exports: ambiguous shape root {name:?}; candidates: {}",
                    candidates
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(", ")
                )),
            }
        }
        roots.into_iter().collect()
    }

    pub(super) fn service(
        &mut self,
        selected: Option<&str>,
        exports: &[String],
    ) -> Option<Service> {
        let export_roots = self.resolve_export_roots(exports);
        let services: Vec<DeclRef<'a>> = self
            .decls
            .values()
            .filter(|decl| matches!(decl.item.decl, Decl::Service(_)) && decl.ns == self.ns)
            .copied()
            .collect();
        let single_service = services.len() == 1;
        let chosen = match (selected, services.as_slice()) {
            (Some(name), _) => {
                let found = services
                    .iter()
                    .find(|d| decl_name(&d.item.decl).is_some_and(|n| n.name == name))
                    .copied();
                if found.is_none() {
                    self.package_error(format!("the package has no service `{name}`"));
                }
                found
            }
            (None, [only]) => Some(*only),
            (None, []) => {
                self.package_error("the package declares no service");
                None
            }
            (None, many) => {
                let names: Vec<String> = many
                    .iter()
                    .filter_map(|d| decl_name(&d.item.decl).map(|n| n.name.clone()))
                    .collect();
                self.package_error(format!(
                    "the package declares several services; choose one of {}",
                    names.join(", ")
                ));
                None
            }
        };
        let Some(decl) = chosen else {
            // Still check every declaration, so one run lists every problem.
            let lowered = self.check_unreached(&BTreeSet::new(), &[], &JsonMap::new(), &[]);
            self.unreached_channels(&[], &[], &mut BTreeMap::new());
            self.report_unplaced();
            let shapes = std::mem::take(&mut self.shapes);
            let operations: Vec<&IrOperation> = lowered.iter().collect();
            self.resolve_doc_links(None, &operations, &shapes);
            return None;
        };
        let file = decl.file;
        let item = decl.item;
        let Decl::Service(block) = &item.decl else {
            return None;
        };
        let id = self.id(&block.name.name);
        self.locate(id.clone(), file, item.span);
        self.service_name = block.name.name.clone();
        self.modifiers(file, item, &[]);
        let annotations =
            self.annotations(file, &item.annotations, &item.modifiers, Position::Service);
        let mut traits = annotations.traits;

        let mut version = None;
        let mut title = None;
        let mut error_docs_base = None;
        let mut version_header = None;
        let mut unversioned = crucible_ir::ir::UnversionedPolicy::Oldest;
        let mut protocol = None;
        let mut auth_scheme = None;
        let mut not_found = None;
        let mut pagination = JsonMap::new();
        let mut operation_names: Vec<&Ident> = Vec::new();
        let mut channel_names = None;
        let mut resource_names: Vec<&Ident> = Vec::new();
        let mut error_names: Vec<&Ident> = Vec::new();
        let mut role_clauses = roles::RoleClauses {
            file,
            ..Default::default()
        };
        let mut clauses = BTreeSet::new();
        for clause in &block.clauses {
            let name = clause.name.name.as_str();
            if matches!(
                name,
                "version"
                    | "title"
                    | "protocol"
                    | "auth"
                    | "paginated"
                    | "notFound"
                    | "errorDocs"
                    | "versionHeader"
                    | "unversioned"
                    | "roles"
                    | "scopes"
                    | "principals"
                    | "channels"
            ) && !clauses.insert(name)
            {
                self.error(
                    file,
                    clause.span,
                    format!("service.duplicate: a service has one `{name}` clause"),
                );
                continue;
            }
            match (clause.name.name.as_str(), &clause.value) {
                ("version", ClauseValue::Value(Value::Str(s))) => version = Some(s.value.clone()),
                ("title", ClauseValue::Value(Value::Str(s))) => title = Some(s.value.clone()),
                ("versionHeader", ClauseValue::Value(Value::Str(s))) => {
                    version_header = Some(s.value.clone());
                }
                ("unversioned", ClauseValue::Value(Value::Ident(policy))) => {
                    unversioned = match policy.name.as_str() {
                        "oldest" => crucible_ir::ir::UnversionedPolicy::Oldest,
                        "required" => crucible_ir::ir::UnversionedPolicy::Required,
                        _ => {
                            self.error(
                                file,
                                policy.span,
                                "service.unversioned: expected oldest or required",
                            );
                            crucible_ir::ir::UnversionedPolicy::Oldest
                        }
                    };
                }
                ("errorDocs", ClauseValue::Value(Value::Str(s))) => {
                    match crucible_ir::error_docs::base(&s.value) {
                        Ok(base) => error_docs_base = Some(base),
                        Err(message) => self.error(file, s.span, message),
                    }
                }
                ("protocol", ClauseValue::Value(Value::Ident(p))) => protocol = Some(p),
                ("auth", ClauseValue::Value(Value::Ident(a))) => auth_scheme = Some(a),
                ("channels", ClauseValue::Value(Value::List(values, _))) => {
                    let names = channel_names.insert(Vec::new());
                    for value in values {
                        match value {
                            Value::Ident(name) => names.push(name),
                            other => self.error(file, other.span(), "expected a channel name"),
                        }
                    }
                }
                ("notFound", ClauseValue::Value(Value::Ident(e))) => not_found = Some(e),
                ("principals", ClauseValue::Value(Value::Ident(e))) => {
                    role_clauses.principals = Some(e);
                }
                ("roles" | "scopes", ClauseValue::Value(Value::List(values, _))) => {
                    let roles = clause.name.name == "roles";
                    if roles {
                        role_clauses.flags.extend(&clause.flags);
                    }
                    let list = if roles {
                        &mut role_clauses.roles
                    } else {
                        &mut role_clauses.scopes
                    };
                    for value in values {
                        match value {
                            Value::Ident(name) if list.iter().any(|n| n.name == name.name) => {
                                self.error(
                                    file,
                                    name.span,
                                    format!("`{}` is listed twice", name.name),
                                );
                            }
                            Value::Ident(name) => list.push(name),
                            other => self.error(file, other.span(), "expected a name"),
                        }
                    }
                }
                ("paginated", ClauseValue::Args(args)) => {
                    pagination = self.pagination_args(file, args);
                }
                (
                    "operations" | "resources" | "errors",
                    ClauseValue::Value(Value::List(values, _)),
                ) => {
                    let list = match clause.name.name.as_str() {
                        "operations" => &mut operation_names,
                        "resources" => &mut resource_names,
                        _ => &mut error_names,
                    };
                    for value in values {
                        match value {
                            Value::Ident(name) if list.iter().any(|n| n.name == name.name) => {
                                self.error(
                                    file,
                                    name.span,
                                    format!("`{}` is listed twice", name.name),
                                );
                            }
                            Value::Ident(name) => list.push(name),
                            other => self.error(file, other.span(), "expected a name"),
                        }
                    }
                }
                (name, _) => self.error(
                    file,
                    clause.span,
                    format!("unknown or malformed service clause `{name}`"),
                ),
            }
        }
        if version.is_none() {
            self.error(
                file,
                block.name.span,
                "a service declares its version: `version \"2026-01-01\"`",
            );
        }
        if let Some(name) = not_found {
            self.designate_not_found(file, name);
        }
        match protocol {
            Some(p) if p.name == "json" => self.protocol = Protocol::CrucibleJson,
            Some(p) => {
                self.error(
                    file,
                    p.span,
                    format!(
                        "protocol `{}` is not supported yet; use `protocol json`",
                        p.name
                    ),
                );
            }
            None => self.error(
                file,
                block.name.span,
                "a service declares its protocol: `protocol json`",
            ),
        }
        traits.insert(self.protocol.trait_id(), Json::Object(JsonMap::new()));
        let mut auth = Vec::new();
        let mut auth_schemes = BTreeMap::new();
        if let Some(scheme) = auth_scheme {
            if scheme.name == "bearer" {
                let scheme_id = builtin("httpBearerAuth");
                traits.insert(scheme_id.clone(), Json::Object(JsonMap::new()));
                auth.push(scheme_id.clone());
                auth_schemes.insert(scheme_id, AuthScheme::Bearer);
            } else {
                self.error(
                    file,
                    scheme.span,
                    format!(
                        "auth scheme `{}` is not supported yet; use `auth bearer`",
                        scheme.name
                    ),
                );
            }
        }
        if let Some(title) = &title {
            traits.insert(builtin("title"), Json::String(title.clone()));
        }
        if !pagination.is_empty() {
            traits.insert(builtin("paginated"), Json::Object(pagination.clone()));
        }
        let docs = self.doc(file, item.doc.as_ref());
        if let Some(docs) = &docs {
            traits.insert(builtin("documentation"), Json::String(docs.clone()));
        }

        // Which resources the service reaches: the roots it lists, and every
        // resource whose `in` chain leads to one of them.
        let roots: BTreeSet<String> = resource_names.iter().map(|r| r.name.clone()).collect();
        for root in &resource_names {
            match self.decl(&root.name).map(|d| &d.item.decl) {
                Some(Decl::Resource(Resource {
                    parent: Some(parent),
                    ..
                })) => self.error(
                    file,
                    root.span,
                    format!(
                        "`{}` is a child of `{}`; the service lists root resources only",
                        root.name, parent.name
                    ),
                ),
                Some(Decl::Resource(_)) => {}
                _ => self.error(
                    file,
                    root.span,
                    format!("`{}` is not a resource", root.name),
                ),
            }
        }
        let reachable = |lowerer: &Self, resource: &str| -> bool {
            let mut current = Some(resource.to_owned());
            let mut seen = BTreeSet::new();
            while let Some(name) = current {
                if roots.contains(&name) {
                    return true;
                }
                if !seen.insert(name.clone()) {
                    return false;
                }
                current = match lowerer.decl(&name).map(|d| &d.item.decl) {
                    Some(Decl::Resource(r)) => r.parent.as_ref().map(|p| p.name.clone()),
                    _ => None,
                };
            }
            false
        };
        let reached: BTreeSet<String> = self
            .decls
            .values()
            .filter_map(|decl| match &decl.item.decl {
                Decl::Resource(r) if reachable(self, &r.name.name) => Some(r.name.name.clone()),
                _ => None,
            })
            .collect();
        let permission_types = self.collect_permissions(&reached);
        let (roles, role_scopes, role_settings) = self.lower_roles(&role_clauses);
        let mut operations: Vec<DeclRef<'a>> = Vec::new();
        for name in &operation_names {
            match self.decl(&name.name) {
                Some(decl) if matches!(&decl.item.decl, Decl::Operation(o) if o.attachment.is_none()) => {
                    operations.push(decl);
                }
                Some(decl) if matches!(decl.item.decl, Decl::Operation(_)) => self.error(
                    file,
                    name.span,
                    format!("`{}` is attached to a resource; the service lists only operations bound to no resource", name.name),
                ),
                _ => self.error(file, name.span, format!("`{}` is not an operation", name.name)),
            }
        }
        let attached: Vec<DeclRef<'a>> = self
            .decls
            .values()
            .filter(|decl| match &decl.item.decl {
                Decl::Operation(o) => o
                    .attachment
                    .as_ref()
                    .is_some_and(|a| reachable(self, &a.resource.name)),
                _ => false,
            })
            .copied()
            .collect();
        let mut unreached = Vec::new();
        for decl in self.decls.values() {
            if let Decl::Operation(o) = &decl.item.decl
                && let Some(attachment) = &o.attachment
                && decl.ns == self.ns
                && !reachable(self, &attachment.resource.name)
            {
                unreached.push((
                    decl.file,
                    attachment.span,
                    format!(
                        "`{}` is not part of the service: the service does not reach `{}`; list it, or its root, in `resources`",
                        o.name.name, attachment.resource.name
                    ),
                ));
            }
        }
        for (file, span, message) in unreached {
            self.warning(file, span, message);
        }
        operations.extend(attached);

        let mut service_errors = Vec::new();
        for name in &error_names {
            match self.decl(&name.name).map(|d| &d.item.decl) {
                Some(Decl::Error(_)) => service_errors.push(self.ref_id(&name.name)),
                _ => self.error(file, name.span, format!("`{}` is not an error", name.name)),
            }
        }

        // Register every operation body, and which structures travel in HTTP
        // requests and responses, before any shape is lowered: member
        // timestamp formats depend on it.
        for decl in &operations {
            self.register_bodies(*decl);
        }
        self.http_outputs.extend(service_errors.iter().cloned());

        let mut lowered = Vec::new();
        for decl in &operations {
            if let Some(op) = self.operation(*decl, &service_errors, &pagination, &auth) {
                lowered.push(op);
            }
        }
        for error in &service_errors {
            self.visit(error);
        }
        lowered.sort_by(|a, b| a.id.name().cmp(b.id.name()));
        let (resources, resource_roots) = self.resources(&reached, &resource_names, &lowered);
        let channels = self.channels(
            file,
            channel_names,
            single_service,
            &auth,
            &mut auth_schemes,
        );

        for root in &export_roots {
            self.named_types.insert(root.clone());
            self.visit(root);
        }
        let version_declared = version.is_some();
        let mut service = Service {
            // Keep visibility during recovery so validation can diagnose annotated operations.
            internal: item.is_internal(),
            recursive_groups: crucible_ir::ir::recursive_groups(&self.shapes),
            protocol: self.protocol,
            errors: service_errors,
            protocol_settings: ProtocolSettings::default(),
            requirements: std::mem::take(&mut self.requirements).into_iter().collect(),
            id,
            version: version.unwrap_or_default(),
            title,
            error_docs_base,
            version_header,
            unversioned,
            docs,
            notes: annotations.notes,
            auth: auth.clone(),
            auth_schemes,
            operations: lowered,
            channels,
            resources,
            resource_roots,
            export_roots,
            // `references` (decision 34b) is not in the grammar yet.
            resource_references: BTreeMap::new(),
            // Cloned, not taken: `check_unreached` must not lower a reached
            // shape a second time and repeat its diagnostics.
            shapes: self.shapes.clone(),
            traits,
            versions: Vec::new(),
            api_version: None,
            internal_traits: BTreeSet::new(),
            permissions: std::mem::take(&mut self.permissions),
            permission_types,
            roles,
            role_scopes,
            role_settings,
            not_found: self.not_found.clone(),
            exceptions: Vec::new(),
            doc_links: BTreeMap::new(),
            doc_link_operations: BTreeMap::new(),
        };
        // A `.cru` service's version is a release its clients name in the
        // `Crucible-Version` header, when it can travel in one.
        service.api_version = Some(service.version.clone())
            .filter(|name| !name.is_empty() && name.bytes().all(|b| b.is_ascii_graphic()));
        // Absent is reported elsewhere; declared, it must travel in a header.
        if version_declared && service.api_version.is_none() {
            self.error_at(
                &service.id,
                &format!("the service's version names the release clients send in the `{}` header: use visible ASCII without spaces", service.version_header()),
            );
        }
        // What each role grants, inclusion and `*` expanded: settled once,
        // in `crucible_ir`, before anything checks or reads it.
        crucible_ir::roles::settle(&mut service);
        // Rules of the IR itself, checked in `crucible_ir::validate`.
        let mut issues = crucible_ir::Diagnostics::default();
        crucible_ir::validate::service(&service, &mut issues);
        for issue in issues.iter() {
            self.error_at(&issue.shape, &issue.message);
        }
        self.check_permissions(&service);
        self.check_roles(&service);
        // Unreached operations attach `NotFoundException` against the
        // service's permissions too.
        self.permissions = service.permissions.clone();
        let included: BTreeSet<&str> = operations
            .iter()
            .filter_map(|decl| decl_name(&decl.item.decl).map(|n| n.name.as_str()))
            .collect();
        // Operations the service does not reach are checked in its context:
        // its errors, default pagination and auth, and the shared rules.
        let errors = service.errors.clone();
        let unreached = self.check_unreached(&included, &errors, &pagination, &auth);
        let mut probe = service.clone();
        probe.channels = self.unreached_channels(&service.channels, &auth, &mut probe.auth_schemes);
        // Every structure is lowered now, so which are used as types is known.
        self.report_unplaced();
        probe.operations = unreached;
        probe.shapes = std::mem::take(&mut self.shapes);
        self.check_unreached_permissions(&probe);
        let mut issues = crucible_ir::Diagnostics::default();
        for operation in &probe.operations {
            crucible_ir::validate::operation(&probe, operation, &mut issues);
        }
        for channel in &probe.channels {
            crucible_ir::validate::channel(&probe, channel, &mut issues);
        }
        for issue in issues.iter() {
            self.error_at(&issue.shape, &issue.message);
        }
        // Every shape and operation is lowered, so each doc link's member
        // can be checked; links into what the service does not reach stay
        // in the table and render as plain text, having no target in it.
        let operations: Vec<&IrOperation> =
            service.operations.iter().chain(&probe.operations).collect();
        let (doc_links, owners) =
            self.resolve_doc_links(Some(&service.id), &operations, &probe.shapes);
        service.doc_links = doc_links;
        service.doc_link_operations = owners;
        service.project_metadata_only();
        Some(service)
    }

    /// Lowers what the service does not reach, only for its diagnostics: a
    /// declaration nothing uses yet must still be a valid one. None of it
    /// enters the IR.
    fn check_unreached(
        &mut self,
        included: &BTreeSet<&str>,
        errors: &[ShapeId],
        pagination: &JsonMap<String, Json>,
        auth: &[ShapeId],
    ) -> Vec<IrOperation> {
        let decls: Vec<DeclRef<'a>> = self.decls.values().copied().collect();
        let operations: Vec<DeclRef<'a>> = decls
            .iter()
            .filter(|decl| {
                matches!(decl.item.decl, Decl::Operation(_))
                    && decl_name(&decl.item.decl)
                        .is_some_and(|n| !included.contains(n.name.as_str()))
            })
            .copied()
            .collect();
        for decl in &operations {
            self.register_bodies(*decl);
        }
        let mut lowered = Vec::new();
        for decl in operations {
            lowered.extend(self.operation(decl, errors, pagination, auth));
        }
        for decl in decls {
            if is_type(&decl.item.decl)
                && let Some(name) = decl_name(&decl.item.decl)
            {
                let id = self.ref_id(&name.name);
                self.visit(&id);
            }
        }
        lowered
    }
}
