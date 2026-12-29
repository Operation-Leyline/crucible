use super::{Names, P, code_span, constant, doc, field, info_path, literal, variant};
use crucible_ir::ir::permissions::Binding;
use crucible_ir::ir::{
    AssignedRoles, Assigns, Condition, Member, Mode, Operation, Requirements, Service, Shape,
    SimpleKind, Value,
};
use crucible_ir::{Diagnostics, ShapeId};

/// `REQUIREMENTS`, `CHECKS` and `ANONYMOUS` for a server marker.
pub(crate) fn marker_items(
    service: &Service,
    op: &Operation,
    diagnostics: &mut Diagnostics,
) -> String {
    let mut out = String::new();
    // Only the model's explicit `anonymous` exempts an operation, never an
    // empty scheme list (a service authenticated outside the model).
    if op.anonymous {
        out.push_str("    const ANONYMOUS: bool = true;\n");
    }
    // The inherent constant `assignment` generates beside the marker.
    if op.assigns.as_ref().is_some_and(Assigns::obliges) {
        out.push_str(&format!(
            "    const ASSIGNS: ::std::option::Option<{P}::Assignment> = ::std::option::Option::Some(Self::ASSIGNMENT);\n"
        ));
    }
    let requirements = match &op.requirements {
        // `Internal` exists only in a client projection; server bindings
        // read the full contract. Undeclared, the runtime refuses it.
        Requirements::Undeclared | Requirements::Internal => return out,
        // Likewise a client projection's: generating a server from it
        // would drop the clauses it removed.
        Requirements::Partial { .. } => {
            diagnostics.push(
                &op.id,
                "the requirements were projected for a client audience; server bindings read the full contract",
            );
            return out;
        }
        Requirements::None { .. } => format!("{P}::Requirements::None"),
        Requirements::Pending { reason, .. } => format!(
            "{P}::Requirements::Pending {{ reason: {} }}",
            literal(reason)
        ),
        Requirements::List { clauses, .. } => {
            let items: Vec<String> = clauses
                .iter()
                .map(|clause| {
                    let permission = info_path(service, &clause.resource, &clause.permission)
                        .unwrap_or_else(|| {
                            diagnostics.push(
                                &op.id,
                                format!(
                                    "requires `{}` on `{}`, which declares no such permission",
                                    clause.permission, clause.resource
                                ),
                            );
                            "permissions::MISSING".to_owned()
                        });
                    format!(
                        "{P}::RequirementInfo {{ mode: {P}::Mode::{}, permission: &{permission}, conditional: {} }}",
                        mode(clause.mode),
                        clause.when.is_some()
                    )
                })
                .collect();
            // A named static, not a `&[..]` temporary: the clauses refer
            // to `PermissionInfo` statics, and Rust 1.88 (the MSRV) does
            // not promote a temporary that does to `'static`.
            format!(
                "{{\n        static CLAUSES: [{P}::RequirementInfo; {}] = [\n            {},\n        ];\n        {P}::Requirements::List(&CLAUSES)\n    }}",
                items.len(),
                items.join(",\n            ")
            )
        }
    };
    out.push_str(&format!(
        "    const REQUIREMENTS: {P}::Requirements = {requirements};\n"
    ));
    if let Some((checks, reads_input)) = checks(service, op, diagnostics) {
        // A clause that binds only `*` (or nothing) and has no `when` reads
        // no input: the parameter is then `_input`, so a service built with
        // `-D warnings` does not refuse it as unused.
        let input = if reads_input { "input" } else { "_input" };
        out.push_str(&format!(
            "    #[allow(clippy::all, unreachable_patterns, unused_parens)]\n    const CHECKS: ::std::option::Option<{P}::Checks<Self::Input>> = ::std::option::Option::Some(|{input}, out| {{\n{checks}    }});\n"
        ));
    }
    out
}

fn mode(mode: Mode) -> &'static str {
    match mode {
        Mode::Check => "Check",
        Mode::Filter => "Filter",
        Mode::Handler => "Handler",
    }
}

/// `impl ExecuteQuery { pub const WRITE_ON_GRAPH: Obligation = .. }`: a
/// constant per `by handler` clause, for `permissions::discharge`, named
/// `<PERMISSION>_ON_<RESOURCE>`. Two clauses can spell the same name
/// (`lockOn` on `Room` and `lock` on `OnRoom`, or `read` on `Doc` twice):
/// the first keeps it and a later one gets the first free ordinal, `_2`,
/// `_3`, in declaration order, never a name an earlier clause holds (`read`
/// on `Doc_2` after a second `read` on `Doc`). Names depend only on earlier
/// clauses, so adding a clause never renames one a handler already uses.
pub(crate) fn obligations(service: &Service, op: &Operation) -> String {
    let mut body = String::new();
    let mut taken: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for (index, clause) in op.requirements.clauses().iter().enumerate() {
        if clause.mode != Mode::Handler {
            continue;
        }
        let Some(path) = info_path(service, &clause.resource, &clause.permission) else {
            continue;
        };
        let resource = service.name_of(&clause.resource);
        let value = service
            .permissions
            .get(&clause.resource)
            .and_then(|r| r.permission(&clause.permission))
            .map_or(clause.permission.as_str(), |p| p.value.as_str());
        let mut text = format!("{} on {resource}, checked by the handler", code_span(value));
        if let Some(docs) = clause
            .docs
            .as_deref()
            .map(str::trim)
            .filter(|d| !d.is_empty())
        {
            text.push_str(&format!(
                ":\n\n{}",
                crucible_codegen_common::docs::escape(docs)
            ));
        }
        let base = format!("{}_ON_{}", constant(&clause.permission), constant(resource));
        let name = if taken.contains(&base) {
            let (ordinal, name) = (2..)
                .map(|ordinal| (ordinal, format!("{base}_{ordinal}")))
                .find(|(_, name)| !taken.contains(name))
                .expect("an unbounded range");
            text.push_str(&format!(
                "\n\nNamed `_{ordinal}`: an earlier clause of this operation is `{base}`."
            ));
            name
        } else {
            base
        };
        taken.insert(name.clone());
        doc(&mut body, "    ", Some(&text));
        body.push_str(&format!(
            "    pub const {name}: {P}::Obligation = {P}::Obligation {{ operation: {}, index: {index}, permission: &{path} }};\n",
            literal(&op.id.to_string()),
        ));
    }
    if body.is_empty() {
        return String::new();
    }
    let allow = if op.notes.deprecated.is_some() {
        "#[allow(deprecated)]\n"
    } else {
        ""
    };
    format!(
        "/// The obligations its `by handler` clauses open: discharge each with\n/// `permissions::discharge`, or close it with `permissions::not_applicable`.\n/// Each is named `<PERMISSION>_ON_<RESOURCE>`; a later clause whose name\n/// an earlier one already spells gets `_2`, `_3`, in declaration order.\n{allow}impl {} {{\n{body}}}\n\n",
        op.name()
    )
}

/// `impl PutRoleBinding { pub const ASSIGNMENT: Assignment = .. }`: the
/// obligation an `assigns <member> at ..` or `assigns loaded at ..` clause
/// opens (docs/roles.md §4.5), for `roles::assign`. Nothing for an
/// operation without one, or with `assigns none`.
pub(crate) fn assignment(service: &Service, op: &Operation) -> String {
    let Some(Assigns::Roles { roles, at, docs }) = &op.assigns else {
        return String::new();
    };
    let (what, member) = match roles {
        AssignedRoles::Member(path) => {
            let path = path.join(".");
            (
                format!("the roles in `{path}`"),
                format!("::std::option::Option::Some({})", literal(&path)),
            )
        }
        AssignedRoles::Loaded => (
            "the stored roles it revokes (`loaded`)".to_owned(),
            "::std::option::Option::None".to_owned(),
        ),
    };
    let mut text = format!(
        "The obligation `assigns` opens: {what}, at or within {}. Discharge it with `roles::assign`, passing each role the request grants or revokes (both, for a replacement: `roles::replaced`) and the binding's scope instance, before any write; a success with it open fails.",
        code_span(service.name_of(&at.resource))
    );
    if let Some(docs) = docs.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
        text.push_str(&format!(
            "\n\n{}",
            crucible_codegen_common::docs::escape(docs)
        ));
    }
    let mut body = String::new();
    doc(&mut body, "    ", Some(&text));
    body.push_str(&format!(
        "    pub const ASSIGNMENT: {P}::Assignment = {P}::Assignment {{ operation: {}, member: {member} }};\n",
        literal(&op.id.to_string()),
    ));
    let allow = if op.notes.deprecated.is_some() {
        "#[allow(deprecated)]\n"
    } else {
        ""
    };
    format!("{allow}impl {} {{\n{body}}}\n\n", op.name())
}

/// The body of `CHECKS`: one push per `Check` or `Filter` clause, inside
/// its condition, and whether it reads the input (a member binding or a
/// `when`). `None` when the operation has no such clause.
fn checks(
    service: &Service,
    op: &Operation,
    diagnostics: &mut Diagnostics,
) -> Option<(String, bool)> {
    let clauses = op.requirements.clauses();
    if !clauses.iter().any(|clause| clause.mode != Mode::Handler) {
        return None;
    }
    let mut out = String::new();
    let mut reads_input = false;
    let boxed = crate::types::boxed_members(service);
    let reader = Reader {
        service,
        boxed: &boxed,
        input: op.input.as_ref(),
    };
    for (index, clause) in clauses.iter().enumerate() {
        if clause.mode == Mode::Handler {
            continue;
        }
        let (Some(resource), Some(permission)) = (
            service.permissions.get(&clause.resource),
            info_path(service, &clause.resource, &clause.permission),
        ) else {
            continue;
        };
        let names = Names::new(service, &clause.resource, resource);
        let all = clause.bindings.last() == Some(&Binding::All);
        let bound = if all {
            &clause.bindings[..clause.bindings.len() - 1]
        } else {
            &clause.bindings[..]
        };
        // Each bound identifier: a value that is always there, or an
        // `Option` the condition makes present.
        let mut present = Vec::new();
        let mut optional = Vec::new();
        for (position, binding) in bound.iter().enumerate() {
            let Binding::Member(path) = binding else {
                diagnostics.push(&op.id, "`*` binds only a resource's own identifier");
                return None;
            };
            let Some(read) = reader.read(path) else {
                diagnostics.push(
                    &op.id,
                    format!("cannot bind `{}`: no such input member", path.join(".")),
                );
                return None;
            };
            reads_input = true;
            if read.optional {
                let name = format!("b{position}");
                present.push(target(service, read.member, &name));
                optional.push((name, read.expression));
            } else {
                present.push(target(
                    service,
                    read.member,
                    &format!("&{}", read.expression),
                ));
            }
        }
        let constructor = if all { "all" } else { "new" };
        let ids = if present.is_empty() {
            format!("::std::iter::empty::<{P}::Target>()")
        } else {
            format!("[{}]", present.join(", "))
        };
        let complete = format!(
            "{P}::ResourceRef::{constructor}(&permissions::{}, {ids})",
            names.info
        );
        let push = match optional.as_slice() {
            [] => format!("out.push({P}::Check::declared({index}, &{permission}, {complete}));\n"),
            _ => {
                let (patterns, values): (Vec<String>, Vec<String>) = optional
                    .iter()
                    .map(|(name, expression)| {
                        (
                            format!("::std::option::Option::Some({name})"),
                            expression.clone(),
                        )
                    })
                    .unzip();
                let (pattern, value) = if optional.len() == 1 {
                    (patterns[0].clone(), values[0].clone())
                } else {
                    (
                        format!("({})", patterns.join(", ")),
                        format!("({})", values.join(", ")),
                    )
                };
                // A binding the condition should have made present binds
                // nothing: the runtime refuses that as a wiring error.
                format!(
                    "out.push({P}::Check::declared({index}, &{permission}, match {value} {{\n    {pattern} => {complete},\n    _ => {P}::ResourceRef::new(&permissions::{}, ::std::iter::empty::<{P}::Target>()),\n}}));\n",
                    names.info
                )
            }
        };
        match &clause.when {
            None => out.push_str(&indent_lines(&push, "        ")),
            Some(condition) => {
                reads_input = true;
                let test = reader.condition(condition, diagnostics, &op.id)?;
                out.push_str(&format!("        if {test} {{\n"));
                out.push_str(&indent_lines(&push, "            "));
                out.push_str("        }\n");
            }
        }
    }
    Some((out, reads_input))
}

fn indent_lines(text: &str, indent: &str) -> String {
    text.lines()
        .map(|line| format!("{indent}{line}\n"))
        .collect()
}

/// `Target::from(..)` of a bound identifier's value.
fn target(service: &Service, member: &Member, value: &str) -> String {
    let value = match service.shape(&member.target) {
        Some(Shape::Simple(simple)) if simple.kind == SimpleKind::String => value.to_owned(),
        Some(Shape::Enum(_)) => format!("{}.as_str()", value.trim_start_matches('&')),
        _ => format!("::std::string::ToString::to_string({value})"),
    };
    format!("{P}::Target::from({value})")
}

/// Reads input member paths as generated Rust.
struct Reader<'a> {
    service: &'a Service,
    boxed: &'a std::collections::BTreeSet<ShapeId>,
    input: Option<&'a ShapeId>,
}

struct Read<'a> {
    /// A place (`input.workspace_id`) when not optional, else an
    /// `Option<&T>` expression.
    expression: String,
    optional: bool,
    /// Clear requests are present even though they supply no value.
    presence: Option<String>,
    member: &'a Member,
}

impl<'a> Reader<'a> {
    fn read(&self, path: &[String]) -> Option<Read<'a>> {
        let mut current = self.input?.clone();
        let mut expression = "input".to_owned();
        let mut optional = false;
        let mut presence = None;
        // Whether `expression`, a place, holds a `Box`. An `Option`
        // expression always yields a plain reference.
        let mut place_boxed = false;
        let mut last = None;
        for segment in path {
            let shape = self.service.shape(&current)?;
            let (Shape::Structure(structure) | Shape::Union(structure)) = shape else {
                return None;
            };
            let member = structure.member(segment)?;
            let boxed = self.boxed.contains(&current.with_member(&member.name));
            presence = None;
            if matches!(shape, Shape::Union(_)) {
                let union = format!("model::{}", self.service.name_of(&current));
                let arm = variant(&member.name);
                let value = if boxed { "&**v" } else { "v" };
                let matched = format!(
                    "{union}::{arm}(v) => ::std::option::Option::Some({value}), _ => ::std::option::Option::None"
                );
                expression = if optional {
                    format!("{expression}.and_then(|v| match v {{ {matched} }})")
                } else if place_boxed {
                    format!("match &*{expression} {{ {matched} }}")
                } else {
                    format!("match &{expression} {{ {matched} }}")
                };
                optional = true;
                place_boxed = false;
            } else {
                let name = field(&member.name);
                let unbox = if boxed { ".map(|v| &**v)" } else { "" };
                let borrow = if member.clearable {
                    "as_value"
                } else {
                    "as_ref"
                };
                if member.clearable {
                    presence = Some(if optional {
                        format!("{expression}.is_some_and(|v| !v.{name}.is_absent())")
                    } else {
                        format!("!{expression}.{name}.is_absent()")
                    });
                }
                expression = match (optional, member.optional_on_server()) {
                    (false, false) => format!("{expression}.{name}"),
                    (false, true) => format!("{expression}.{name}.{borrow}(){unbox}"),
                    (true, false) if boxed => format!("{expression}.map(|v| &*v.{name})"),
                    (true, false) => format!("{expression}.map(|v| &v.{name})"),
                    (true, true) => {
                        format!("{expression}.and_then(|v| v.{name}.{borrow}()){unbox}")
                    }
                };
                place_boxed = !optional && !member.optional_on_server() && boxed;
                optional |= member.optional_on_server();
            }
            current = member.target.clone();
            last = Some(member);
        }
        Some(Read {
            expression,
            optional,
            presence,
            member: last?,
        })
    }

    /// A `when` condition as a Rust `bool` expression.
    fn condition(
        &self,
        condition: &Condition,
        diagnostics: &mut Diagnostics,
        op: &ShapeId,
    ) -> Option<String> {
        let all = |parts: &[Condition], join: &str, diagnostics: &mut Diagnostics| {
            let parts: Option<Vec<String>> = parts
                .iter()
                .map(|part| self.condition(part, diagnostics, op))
                .collect();
            Some(format!("({})", parts?.join(join)))
        };
        match condition {
            Condition::And(parts) => all(parts, " && ", diagnostics),
            Condition::Or(parts) => all(parts, " || ", diagnostics),
            Condition::Not(inner) => Some(format!("!{}", self.condition(inner, diagnostics, op)?)),
            Condition::Has(path) => {
                let read = self.readable(path, diagnostics, op)?;
                Some(if let Some(presence) = read.presence {
                    presence
                } else if read.optional {
                    format!("{}.is_some()", read.expression)
                } else {
                    "true".to_owned()
                })
            }
            Condition::Equals(path, value) => {
                self.compare(path, std::slice::from_ref(value), diagnostics, op)
            }
            Condition::In(path, values) => self.compare(path, values, diagnostics, op),
        }
    }

    fn readable(
        &self,
        path: &[String],
        diagnostics: &mut Diagnostics,
        op: &ShapeId,
    ) -> Option<Read<'a>> {
        let read = self.read(path);
        if read.is_none() {
            diagnostics.push(
                op,
                format!("`when` reads `{}`, which the input lacks", path.join(".")),
            );
        }
        read
    }

    /// `path == value`, or `path` equal to any of `values`: false when the
    /// path is absent.
    fn compare(
        &self,
        path: &[String],
        values: &[Value],
        diagnostics: &mut Diagnostics,
        op: &ShapeId,
    ) -> Option<String> {
        let read = self.readable(path, diagnostics, op)?;
        let shape = self.service.shape(&read.member.target);
        let mut tests = Vec::new();
        for value in values {
            let test = match (shape, value) {
                (Some(Shape::Enum(_)), Value::String(text)) => {
                    format!("v.as_str() == {}", literal(text))
                }
                (Some(Shape::IntEnum(_)), Value::Number(n)) => format!("v.as_i32() == {n}"),
                (Some(Shape::Simple(simple)), value) => match (simple.kind, value) {
                    (SimpleKind::String, Value::String(text)) => {
                        format!("v.as_str() == {}", literal(text))
                    }
                    (SimpleKind::Boolean, Value::Bool(true)) => "*v".to_owned(),
                    (SimpleKind::Boolean, Value::Bool(false)) => "!*v".to_owned(),
                    (
                        SimpleKind::Byte
                        | SimpleKind::Short
                        | SimpleKind::Integer
                        | SimpleKind::Long,
                        Value::Number(n),
                    ) if n.is_i64() => format!("i64::from(*v) == {n}"),
                    // Compared in the member's own type: the literal is
                    // the nearest value of it, as the decoded input is.
                    (SimpleKind::Float, Value::Number(n)) => {
                        let n = n.as_f64().unwrap_or_default();
                        // Beyond `f32`'s range the literal has no nearest
                        // value: `1e300_f32` does not compile.
                        #[allow(clippy::cast_possible_truncation)]
                        if !(n as f32).is_finite() {
                            diagnostics.push(
                                op,
                                format!(
                                    "`when` compares the float `{}` with {n:?}, outside the range of a float",
                                    path.join(".")
                                ),
                            );
                            return None;
                        }
                        format!("*v == {n:?}_f32")
                    }
                    (SimpleKind::Double, Value::Number(n)) => {
                        let n = n.as_f64().unwrap_or_default();
                        format!("*v == {n:?}_f64")
                    }
                    _ => {
                        diagnostics.push(
                            op,
                            format!(
                                "`when` compares `{}` with {value}, which the Rust server cannot evaluate",
                                path.join(".")
                            ),
                        );
                        return None;
                    }
                },
                _ => {
                    diagnostics.push(
                        op,
                        format!(
                            "`when` compares `{}` with {value}, which the Rust server cannot evaluate",
                            path.join(".")
                        ),
                    );
                    return None;
                }
            };
            tests.push(test);
        }
        let test = tests.join(" || ");
        Some(if read.optional {
            format!("{}.is_some_and(|v| {test})", read.expression)
        } else {
            format!("{{ let v = &{}; {test} }}", read.expression)
        })
    }
}
