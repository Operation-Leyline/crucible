use crucible_lang::ast::{
    Annotation, Arg, AssignedRoles, Assignment, AssignmentKind, BindingValue, BodyKind, Clause,
    ClauseValue, Condition, ConditionKind, Constraint, ConstraintValue, Decl, EnumValue,
    ErrorEntry, GrantList, Ident, Item, Key, Member, MemberKind, MetaType, OpEntry,
    PermissionEntry, Requirement, RequirementKind, ResourceEntry, ResourceEntryKind, RoleEntryKind,
    ScopeTarget, Target, TypeRef, Value,
};

// ---- source forms ----------------------------------------------------------

/// A declaration as source, without documentation or examples: what it is,
/// at a glance.
pub(super) fn render_item(item: &Item) -> String {
    let mut out = String::new();
    for annotation in &item.annotations {
        out.push_str(&render_annotation(annotation));
        out.push('\n');
    }
    for modifier in &item.modifiers {
        out.push_str(&modifier.name);
        out.push(' ');
    }
    out.push_str(&match &item.decl {
        Decl::Service(block) => braces(
            &format!("service {}", block.name.name),
            block.clauses.iter().map(render_clause).collect(),
        ),
        Decl::Protocol(block) => braces(
            &format!("protocol {}", block.name.name),
            block.clauses.iter().map(render_clause).collect(),
        ),
        Decl::Resource(resource) => {
            let mut head = format!("resource {}", resource.name.name);
            if let Some(parent) = &resource.parent {
                head.push_str(&format!(" in {}", parent.name));
            }
            braces(
                &head,
                resource
                    .entries
                    .iter()
                    .map(render_entry)
                    .chain(resource.permissions.iter().map(render_permission))
                    .collect(),
            )
        }
        Decl::Operation(operation) => {
            let mut head = format!("operation {}", operation.name.name);
            if let Some(attachment) = &operation.attachment {
                head.push_str(&format!(
                    " {} {}",
                    attachment.role.name, attachment.resource.name
                ));
                if attachment.collection {
                    head.push_str(" collection");
                }
            }
            braces(&head, render_entries(&operation.entries))
        }
        Decl::Channel(channel) => {
            use crucible_lang::ast::ChannelEntry;
            braces(
                &format!("channel {}", channel.name.name),
                channel
                    .entries
                    .iter()
                    .map(|entry| match entry {
                        ChannelEntry::Path(path) => format!("path {}", quote(&path.value)),
                        ChannelEntry::ClientMessage(name) => {
                            format!("client message {}", name.name)
                        }
                        ChannelEntry::ServerMessage(name) => {
                            format!("server message {}", name.name)
                        }
                        ChannelEntry::Requirement(requirement) => render_requirement(requirement),
                    })
                    .collect(),
            )
        }
        Decl::Template(template) => braces(
            &format!("template {}", template.role.name),
            render_entries(&template.entries),
        ),
        Decl::Structure(structure) => {
            let mut head = format!("structure {}", structure.name.name);
            if let Some(resource) = &structure.resource {
                head.push_str(&format!(" for {}", resource.name));
                for other in &structure.also {
                    head.push_str(&format!(", {}", other.name));
                }
            }
            braces(&head, structure.members.iter().map(render_member).collect())
        }
        Decl::Union(union) => braces(
            &format!("union {}", union.name.name),
            union.members.iter().map(render_member).collect(),
        ),
        Decl::Error(error) => braces(
            &format!("error {}", error.name.name),
            error
                .entries
                .iter()
                .map(|entry| match entry {
                    ErrorEntry::Status(status) => format!("status {}", status.text),
                    ErrorEntry::Retryable {
                        throttling,
                        reasons,
                        ..
                    } => {
                        let mut clause = "retryable".to_owned();
                        if *throttling {
                            clause.push_str(" throttling");
                        }
                        if let Some(reasons) = reasons {
                            let names = reasons
                                .iter()
                                .map(|reason| reason.name.as_str())
                                .collect::<Vec<_>>()
                                .join(", ");
                            clause.push_str(&format!(" reasons [{names}]"));
                        }
                        clause
                    }
                    ErrorEntry::Member(member) => render_member(member),
                })
                .collect(),
        ),
        Decl::Enum(enumeration) => {
            let mut head = format!("enum {}", enumeration.name.name);
            if let Some(base) = &enumeration.base {
                head.push_str(&format!(": {}", base.name));
            }
            braces(
                &head,
                enumeration.values.iter().map(render_enum_value).collect(),
            )
        }
        Decl::Scalar(scalar) => format!(
            "{} {}{}",
            scalar.kind.name,
            scalar.name.name,
            render_constraints(&scalar.constraints)
        ),
        Decl::List(list) => format!(
            "list {}: {}{}",
            list.name.name,
            list.member.name,
            render_constraints(&list.constraints)
        ),
        Decl::Map(map) => format!(
            "map {}: {} -> {}{}",
            map.name.name,
            map.key.name,
            map.value.name,
            render_constraints(&map.constraints)
        ),
        Decl::Metadata(metadata) => {
            let targets: Vec<String> = metadata
                .targets
                .iter()
                .map(|words| names(words, " "))
                .collect();
            let mut out = format!("metadata {} on {}", metadata.name.name, targets.join(", "));
            match &metadata.ty {
                Some(MetaType::Type(ty)) => out.push_str(&format!(": {}", render_type(ty))),
                Some(MetaType::Enum(values)) => out.push_str(&format!(
                    ": enum {{ {} }}",
                    values
                        .iter()
                        .map(render_enum_value)
                        .collect::<Vec<_>>()
                        .join(", ")
                )),
                None => {}
            }
            if !metadata.conflicts.is_empty() {
                out.push_str(&format!(" conflicts {}", names(&metadata.conflicts, ", ")));
            }
            if let Some(retention) = &metadata.retention {
                out.push_str(&format!(" retention {}", retention.name));
            }
            out
        }
        Decl::Rule(rule) => {
            let mut out = format!("rule {}", rule.name.name);
            for flag in &rule.flags {
                out.push(' ');
                out.push_str(&flag.name);
            }
            out
        }
        Decl::Except(except) => format!(
            "except {} for {} because {}",
            except.rule.name,
            except.target.name,
            quote(&except.reason.value)
        ),
        Decl::Migration(migration) => format!(
            "migration {} from {}",
            quote(&migration.version.value),
            quote(&migration.from.value)
        ),
        Decl::Conversion(conversion) => format!(
            "conversion {} -> {} by {}hook",
            conversion.from.name,
            conversion.to.name,
            if conversion.hook.is_async {
                "async "
            } else {
                ""
            }
        ),
        Decl::Scope(scope) => format!(
            "scope {} = {} on {}",
            scope.name.name,
            quote(&scope.value.value),
            match &scope.target {
                ScopeTarget::Service(_) => "service".to_owned(),
                ScopeTarget::Resource { name, every: true } => format!("{}(*)", name.name),
                ScopeTarget::Resource { name, .. } => name.name.clone(),
            }
        ),
        Decl::Role(role) => braces(
            &format!("role {} = {}", role.name.name, quote(&role.value.value)),
            role.entries
                .iter()
                .map(|entry| match &entry.kind {
                    RoleEntryKind::At(list)
                    | RoleEntryKind::Includes(list)
                    | RoleEntryKind::Holders(list)
                    | RoleEntryKind::AssignedBy(list) => {
                        format!("{} [{}]", entry.keyword.name, names(list, ", "))
                    }
                    RoleEntryKind::Grants(grant) => format!(
                        "grants {} [{}]{}",
                        grant.resource.name,
                        match &grant.permissions {
                            GrantList::Named(list) => names(list, ", "),
                            GrantList::All { except, .. } if except.is_empty() => "*".to_owned(),
                            GrantList::All { except, .. } =>
                                format!("* except [{}]", names(except, ", ")),
                        },
                        if grant.by_service.is_some() {
                            " by service"
                        } else {
                            ""
                        }
                    ),
                })
                .collect(),
        ),
    });
    out
}

fn names(idents: &[Ident], separator: &str) -> String {
    idents
        .iter()
        .map(|ident| ident.name.as_str())
        .collect::<Vec<_>>()
        .join(separator)
}

/// `head { .. }` with each line indented, or `head {}`.
fn braces(head: &str, lines: Vec<String>) -> String {
    if lines.is_empty() {
        return format!("{head} {{}}");
    }
    let mut out = format!("{head} {{\n");
    for line in lines {
        for piece in line.lines() {
            out.push_str("    ");
            out.push_str(piece);
            out.push('\n');
        }
    }
    out.push('}');
    out
}

/// An operation's or template's entries, without examples: they are values
/// to read in the source, not part of the shape.
fn render_entries(entries: &[OpEntry]) -> Vec<String> {
    entries
        .iter()
        .filter_map(|entry| match entry {
            OpEntry::Http(http) => Some(format!(
                "http {} {}{}",
                http.method.name,
                quote(&http.uri.value),
                http.status
                    .as_ref()
                    .map(|status| format!(" -> {}", status.text))
                    .unwrap_or_default()
            )),
            OpEntry::Call(call) => Some(format!("{}({})", call.name.name, render_args(&call.args))),
            OpEntry::Body(body) => {
                let mut head = String::new();
                for modifier in &body.modifiers {
                    head.push_str(&modifier.name);
                    head.push(' ');
                }
                head.push_str(match body.kind {
                    BodyKind::Input => "input",
                    BodyKind::Output => "output",
                });
                Some(braces(
                    &head,
                    body.members.iter().map(render_member).collect(),
                ))
            }
            OpEntry::Errors(errors, _) => Some(format!("errors [{}]", names(errors, ", "))),
            OpEntry::Example(_) => None,
            OpEntry::Requirement(requirement) => Some(render_requirement(requirement)),
            OpEntry::Assigns(assignment) => Some(render_assignment(assignment)),
        })
        .collect()
}

fn render_requirement(requirement: &Requirement) -> String {
    match &requirement.kind {
        RequirementKind::None(_) => "requires none".to_owned(),
        RequirementKind::Pending(reason) => {
            format!("requires pending because {}", quote(&reason.value))
        }
        RequirementKind::Filters {
            permission,
            resource,
        } => format!("filters {} on {}", permission.name, resource.name),
        RequirementKind::Requires {
            permission,
            target,
            when,
            handler,
        } => {
            let mut out = format!("requires {}", permission.name);
            if let Some(target) = target {
                out.push_str(&format!(" on {}", render_target(target)));
            }
            if let Some(when) = when {
                out.push_str(&format!(" when {}", render_condition(when)));
            }
            if handler.is_some() {
                out.push_str(" by handler");
            }
            out
        }
    }
}

fn render_target(target: &Target) -> String {
    let mut out = target.resource.name.clone();
    if let Some(bindings) = &target.bindings {
        let bindings: Vec<String> = bindings
            .iter()
            .map(|b| {
                let value = match &b.value {
                    BindingValue::All(_) => "*".to_owned(),
                    BindingValue::Label(label) => format!("${}", label.name),
                    BindingValue::Path(path) => names(&path.parts, "."),
                };
                match &b.name {
                    Some(name) => format!("{}: {value}", name.name),
                    None => value,
                }
            })
            .collect();
        out.push_str(&format!("({})", bindings.join(", ")));
    }
    out
}

fn render_assignment(assignment: &Assignment) -> String {
    match &assignment.kind {
        AssignmentKind::None { reason, .. } => {
            format!("assigns none because {}", quote(&reason.value))
        }
        AssignmentKind::Roles { roles, at } => {
            let roles = match roles {
                AssignedRoles::Member(path) => names(&path.parts, "."),
                AssignedRoles::Loaded(_) => "loaded".to_owned(),
            };
            format!("assigns {roles} at {}", render_target(at))
        }
    }
}

fn render_condition(condition: &Condition) -> String {
    let group = |c: &Condition| match c.kind {
        ConditionKind::And(_) | ConditionKind::Or(_) => format!("({})", render_condition(c)),
        _ => render_condition(c),
    };
    match &condition.kind {
        ConditionKind::Has(path) => format!("has {}", names(&path.parts, ".")),
        ConditionKind::Equals(path, value) => {
            format!("{} == {}", names(&path.parts, "."), render_value(value))
        }
        ConditionKind::In(path, value) => {
            format!("{} in {}", names(&path.parts, "."), render_value(value))
        }
        ConditionKind::And(parts) => parts.iter().map(group).collect::<Vec<_>>().join(" and "),
        ConditionKind::Or(parts) => parts.iter().map(group).collect::<Vec<_>>().join(" or "),
        ConditionKind::Not(inner) => format!("not {}", group(inner)),
    }
}

fn render_permission(entry: &PermissionEntry) -> String {
    let mut out = render_prefix(&entry.annotations, &entry.modifiers);
    out.push_str(&format!(
        "permission {} = {}",
        entry.name.name,
        quote(&entry.value.value)
    ));
    out
}

fn render_clause(clause: &Clause) -> String {
    match &clause.value {
        ClauseValue::Args(args) => format!("{}({})", clause.name.name, render_args(args)),
        ClauseValue::Block(inner) => {
            braces(&clause.name.name, inner.iter().map(render_clause).collect())
        }
        ClauseValue::Value(value) => {
            let mut out = format!("{} {}", clause.name.name, render_value(value));
            for flag in &clause.flags {
                out.push(' ');
                out.push_str(&flag.name);
            }
            out
        }
    }
}

pub(super) fn render_entry(entry: &ResourceEntry) -> String {
    let mut out = render_prefix(&entry.annotations, &entry.modifiers);
    out.push_str(&format!(
        "{} {}{}: {}",
        match entry.kind {
            ResourceEntryKind::Id => "id",
            ResourceEntryKind::Property => "property",
        },
        entry.name.name,
        if entry.optional { "?" } else { "" },
        render_type(&entry.ty)
    ));
    if let Some(alias) = &entry.alias {
        out.push_str(&format!(" as {}", alias.name));
    }
    out
}

/// A member on one line, as written: annotations, modifiers, then the member.
pub(super) fn render_member(member: &Member) -> String {
    let mut out = render_prefix(&member.annotations, &member.modifiers);
    match &member.kind {
        MemberKind::Include(name) => out.push_str(&format!("include {}", name.name)),
        MemberKind::All(_) => out.push_str("$*"),
        MemberKind::Elided {
            name,
            alias,
            optional,
        } => {
            out.push('$');
            out.push_str(&name.name);
            if let Some(alias) = alias {
                out.push_str(&format!(" as {}", alias.name));
            }
            if *optional {
                out.push('?');
            }
        }
        MemberKind::Field {
            name,
            optional,
            ty,
            default,
        } => {
            out.push_str(&name.name);
            if *optional {
                out.push('?');
            }
            if let Some(ty) = ty {
                out.push_str(&format!(": {}", render_type(ty)));
            }
            if let Some(default) = default {
                out.push_str(&format!(" = {}", render_value(default)));
            }
        }
    }
    out
}

fn render_enum_value(value: &EnumValue) -> String {
    let mut out = render_prefix(&value.annotations, &value.modifiers);
    out.push_str(&value.name.name);
    if let Some(inner) = &value.value {
        out.push_str(&format!(" = {}", render_value(inner)));
    }
    out
}

fn render_prefix(annotations: &[Annotation], modifiers: &[Ident]) -> String {
    let mut out = String::new();
    for annotation in annotations {
        out.push_str(&render_annotation(annotation));
        out.push(' ');
    }
    for modifier in modifiers {
        out.push_str(&modifier.name);
        out.push(' ');
    }
    out
}

fn render_annotation(annotation: &Annotation) -> String {
    if annotation.args.is_empty() {
        format!("@{}", annotation.name.name)
    } else {
        format!(
            "@{}({})",
            annotation.name.name,
            render_args(&annotation.args)
        )
    }
}

fn render_args(args: &[Arg]) -> String {
    args.iter()
        .map(|arg| match &arg.key {
            Some(Key::Name(key)) => format!("{}: {}", key.name, render_value(&arg.value)),
            Some(Key::Text(key)) => format!("{} = {}", quote(&key.value), render_value(&arg.value)),
            None => render_value(&arg.value),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub(super) fn render_type(ty: &TypeRef) -> String {
    format!("{}{}", ty.name.name, render_constraints(&ty.constraints))
}

fn render_constraints(constraints: &[Constraint]) -> String {
    if constraints.is_empty() {
        return String::new();
    }
    let inner: Vec<String> = constraints.iter().map(render_constraint).collect();
    format!(" {{ {} }}", inner.join("; "))
}

pub(super) fn render_constraint(constraint: &Constraint) -> String {
    let name = &constraint.name.name;
    match &constraint.value {
        ConstraintValue::Flag => name.clone(),
        ConstraintValue::Range { min, max } => format!(
            "{name} {}..{}",
            min.as_ref().map_or("", |n| n.text.as_str()),
            max.as_ref().map_or("", |n| n.text.as_str())
        ),
        ConstraintValue::Value(value) => format!("{name} {}", render_value(value)),
    }
}

pub(super) fn render_value(value: &Value) -> String {
    match value {
        Value::Str(s) => quote(&s.value),
        Value::Number(n) => n.text.clone(),
        Value::Ident(ident) => ident.name.clone(),
        Value::List(items, _) => format!(
            "[{}]",
            items
                .iter()
                .map(render_value)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Object(fields, _) if fields.is_empty() => "{}".to_owned(),
        Value::Object(fields, _) => format!(
            "{{ {} }}",
            fields
                .iter()
                .map(|field| {
                    let key = match &field.key {
                        Key::Name(name) => name.name.clone(),
                        Key::Text(text) => quote(&text.value),
                    };
                    format!("{key}: {}", render_value(&field.value))
                })
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// A string literal as the source would write it.
pub(super) fn quote(text: &str) -> String {
    let mut out = String::from('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if c.is_control() => out.push_str(&format!("\\u{{{:x}}}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
