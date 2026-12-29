//! The older API versions a service still serves (docs/api-versions.md):
//! each one's release as its own module of types and operations, the
//! version constants handlers branch on, the `'static` conversions the
//! framework applies between one version and the next, and the `Migration`
//! trait of each migration whose steps need the service's hooks.

use std::collections::{BTreeMap, BTreeSet};

use crucible_ir::ir::{Hook, Operation, ResponseMode, Service, Shape, VersionStep};
use crucible_ir::{Diagnostics, ShapeId};

use crate::info::constant;
use crate::names::{function, literal};

mod conversion;
mod paths;

use conversion::conversion;

const RT: &str = "::crucible_server_runtime_rust::__generated";

/// One hook a migration's `Migration` trait declares. A hook is one step's
/// conversion of one shape in one direction, whatever operations reach it
/// (decision 82): an operation added since that reaches it adds its name to
/// the documentation, never a method.
struct HookMethod {
    /// What the method converts: its documentation's first line.
    doc: String,
    /// The method's signature, as the trait declares it.
    signature: String,
    /// The operations whose values reach the hook, by name.
    operations: BTreeSet<String>,
    /// Its registration with the framework, in the `versions` module.
    register: String,
}

impl HookMethod {
    /// The method, as the trait declares it.
    fn decl(&self) -> String {
        let mut out = format!("    /// {}\n", self.doc);
        let names: Vec<String> = self
            .operations
            .iter()
            .map(|name| format!("`{name}`"))
            .collect();
        if let Some((last, rest)) = names.split_last() {
            let names = if rest.is_empty() {
                last.clone()
            } else {
                format!("{} and {last}", rest.join(", "))
            };
            out.push_str(&format!("    ///\n    /// Needed by {names}.\n"));
        }
        out.push_str(&self.signature);
        out
    }
}

/// The hooks of each migration, by its older version's index, then by
/// method name.
type Methods = Vec<BTreeMap<String, HookMethod>>;

/// The `versions` module, or nothing for a service with one version.
pub(crate) fn emit(
    service: &Service,
    options: &crate::Options,
    diagnostics: &mut Diagnostics,
) -> String {
    if service.versions.is_empty() {
        return String::new();
    }
    let current = service.versions.len();
    // Every version's model, oldest first, the current last.
    let models: Vec<&Service> = service
        .versions
        .iter()
        .map(|version| version.service.as_ref())
        .chain([service])
        .collect();
    let names: Vec<&str> = service
        .versions
        .iter()
        .map(|version| version.name.as_str())
        .chain([service.version.as_str()])
        .collect();

    let mut out = String::from(
        "/// The API versions this service serves, oldest first. A request names\n/// one in the `Crucible-Version` header; a handler that changed behaviour\n/// branches on `self.context().api_version()`.\npub mod versions {\n",
    );
    if service.version_header.is_some() {
        out = out.replace("`Crucible-Version`", "configured release");
    }
    let mut constants = BTreeSet::from(["CURRENT".to_owned()]);
    for (order, name) in names.iter().enumerate() {
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_graphic()) {
            diagnostics.push(
                &service.id,
                format!(
                    "API version \"{name}\" travels in a header: use visible ASCII without spaces"
                ),
            );
        }
        let constant = version_constant(name);
        if !constants.insert(constant.clone()) {
            diagnostics.push(
                &service.id,
                format!("API version \"{name}\" has the same Rust name, {constant}, as another"),
            );
        }
        out.push_str(&format!(
            "    pub const {constant}: {RT}::versioning::ApiVersion = {RT}::versioning::ApiVersion::new({order}, {});\n",
            literal(name)
        ));
    }
    out.push_str(&format!(
        "    /// The version this build implements.\n    pub const CURRENT: {RT}::versioning::ApiVersion = {};\n",
        version_constant(names[current])
    ));

    // One conversion per operation and version step, shared by every
    // older version's chain that crosses it.
    let mut methods: Methods = (0..current).map(|_| BTreeMap::new()).collect();
    let mut steps = String::new();
    let mut chains = String::new();
    let mut registrations = String::new();
    let mut built = BTreeMap::<String, bool>::new();
    let mut lenient: Vec<_> = service
        .versions
        .iter()
        .map(|version| crate::models::output_reachable(&version.release))
        .collect();
    lenient.push(BTreeSet::new());
    let strict: Vec<_> = models
        .iter()
        .zip(&lenient)
        .map(|(model, lenient)| {
            crate::models::effective_strict(model, options.strict_inputs, lenient)
        })
        .collect();
    // Operations gone without a handler, by the migration that dropped
    // them: every older version's chain reaches the same gap.
    let mut gone = BTreeSet::new();
    // Steps naming a shape neither of their releases has, reported once.
    let mut orphans = BTreeSet::new();
    for (index, version) in service.versions.iter().enumerate() {
        let module = version_module(&version.name);
        let constant = version_constant(&version.name);
        // An operation the release had that its projection leaves out was
        // dropped since under an exception, which the migration that
        // dropped it records as retired. Any other drop the compiler
        // refuses: only an edited IR gets here, and nothing would serve
        // the operation.
        for released in &version.release.operations {
            if operation(models[index], &released.id).is_some() {
                continue;
            }
            let frozen = |at: usize| {
                let model = if at == current {
                    service
                } else {
                    service.versions[at].release.as_ref()
                };
                operation(model, &released.id).is_some()
            };
            let mut last = index;
            while last < current && frozen(last + 1) {
                last += 1;
            }
            if last == current {
                // The current model has it, so every projection should:
                // only a projection that lost it gets here.
                if gone.insert((released.id.clone(), index)) {
                    diagnostics.push(
                        &released.id,
                        format!(
                            "{op} is in the current model but not in API version {release} as it sees it; nothing serves it at {release}",
                            op = released.name(),
                            release = names[index],
                        ),
                    );
                }
                continue;
            }
            if service.versions[last].retired.contains(&released.id)
                || !gone.insert((released.id.clone(), last))
            {
                continue;
            }
            diagnostics.push(
                &released.id,
                format!(
                    "{op} is not in API version {next}, and the migration from {from} neither removes it with `remove operation {op}` nor retires it; nothing serves it at {from} or before",
                    op = released.name(),
                    next = names[last + 1],
                    from = names[last],
                ),
            );
        }
        for old_op in &version.service.operations {
            // The last version that has the operation serves it.
            let mut last = index;
            while last < current && operation(models[last + 1], &old_op.id).is_some() {
                last += 1;
            }
            let served_by = if last == current {
                None
            } else if service.versions[last].steps.iter().any(|step| {
                matches!(
                    step,
                    VersionStep::Hooked { hook: Hook::RemoveOperation { operation }, .. }
                        if operation == &old_op.id
                )
            }) {
                // The handler takes the last version's types.
                let at_last = operation(models[last], &old_op.id).expect("the last version has it");
                Some(legacy(&models, last, at_last, &mut methods, diagnostics))
            } else if service.versions[last].retired.contains(&old_op.id) {
                // Dropped under an exception: the compiler warned that
                // `last` and the versions before it no longer serve it.
                continue;
            } else {
                // Gone without a handler or an exception, which the compiler
                // refuses (`crucible_lang::versions`): only an edited IR
                // gets here, and nothing would serve the operation.
                if gone.insert((old_op.id.clone(), last)) {
                    diagnostics.push(
                        &old_op.id,
                        format!(
                            "{op} is not in API version {next}, and the migration from {from} neither removes it with `remove operation {op}` nor retires it; nothing serves it at {from} or before",
                            op = old_op.name(),
                            next = names[last + 1],
                            from = names[last],
                        ),
                    );
                }
                continue;
            };
            let mut chain = Vec::new();
            let mut identity_chain = true;
            for step in index..last {
                let name = format!("{}_{step}", constant_name(old_op));
                let name = format!("steps::{name}");
                if let Some(empty) = built.get(&name) {
                    identity_chain &= empty;
                } else {
                    let conversion = conversion(
                        &models,
                        service,
                        step,
                        &old_op.id,
                        &mut methods,
                        &mut orphans,
                        diagnostics,
                    );
                    identity_chain &= conversion.empty;
                    built.insert(name.clone(), conversion.empty);
                    steps.push_str(&format!(
                        "            pub(in super::super) static {}: Conversion = {};\n",
                        name.trim_start_matches("steps::"),
                        conversion.code,
                    ));
                }
                chain.push(format!("&super::{name}"));
            }
            // A static, so the chain is `'static` without promotion.
            let chain_name = format!("chains::{}_{index}", constant_name(old_op));
            chains.push_str(&format!(
                "            pub(in super::super) static {}: &[&Conversion] = &[{}];\n",
                chain_name.trim_start_matches("chains::"),
                chain.join(", ")
            ));
            let (serving, served_by) = match served_by {
                None => (format!("super::{}", old_op.name()), "None".to_owned()),
                Some(key) => (
                    format!(
                        "{}::{}",
                        version_module(&service.versions[last].name),
                        old_op.name()
                    ),
                    format!(
                        "Some(({}, {}))",
                        version_constant(&service.versions[last].name),
                        literal(&key)
                    ),
                ),
            };
            let identity = last == current
                && identity_chain
                && operation(service, &old_op.id)
                    .and_then(|new| {
                        crucible_ir::versions::identical_operation_closure(
                            models[index],
                            old_op,
                            service,
                            new,
                        )
                    })
                    .is_some_and(|closure| {
                        closure.iter().all(|id| {
                            strict[index].contains(id) == strict[current].contains(id)
                                && service.shape(id).is_some_and(identity_representation)
                        })
                    });
            if identity {
                let add = if old_op.response_mode == ResponseMode::ServerStream {
                    "add_versioned_stream_identity"
                } else {
                    "add_versioned_identity"
                };
                registrations.push_str(&format!(
                    "\n            .{add}::<{module}::{old}, {serving}>({constant}, __conversions::{chain_name})",
                    old = old_op.name(),
                ));
            } else {
                let add = if old_op.response_mode == ResponseMode::ServerStream {
                    "add_versioned_stream"
                } else {
                    "add_versioned"
                };
                registrations.push_str(&format!(
                    "\n            .{add}::<{module}::{old}, {serving}>({constant}, __conversions::{chain_name}, {served_by})",
                    old = old_op.name(),
                ));
            }
        }
    }

    // Each older release, generated as the current version is but without
    // the extras only the current version serves, with the hooks its
    // migration to the next version needs.
    for (index, version) in service.versions.iter().enumerate() {
        let old = version.service.as_ref();
        let old_options = crate::Options {
            mcp: false,
            explorer: None,
            validation_error: present(old, options.validation_error.as_ref()),
            internal_error: present(old, options.internal_error.as_ref()),
            unknown_operation_error: present(old, options.unknown_operation_error.as_ref()),
            strict_inputs: options.strict_inputs,
            require_rejection: false,
        };
        // A module inside the current server: the release it serves is the
        // `versions` table's, not one of its own.
        let mut module = old.clone();
        module.api_version = None;
        let parent = older_requirements(service, &mut module, version, diagnostics);
        // Output reachability is the frozen release's, by the ids every
        // release shares (decision 71): an operation added since does not
        // make a strict structure only the release's inputs reached lenient.
        let mut body = crate::body_with(
            &module,
            &old_options,
            &module,
            &lenient[index],
            parent,
            diagnostics,
        );
        if !methods[index].is_empty()
            && (old.shapes.keys().any(|id| id.name() == "Migration")
                || old.operations.iter().any(|op| op.name() == "Migration"))
        {
            diagnostics.push(
                &service.id,
                format!(
                    "release `{}` declares `Migration`, the name of the trait its migration's hooks generate; rename it in the current model and the migration",
                    version.name
                ),
            );
        }
        if !methods[index].is_empty() {
            let decls: String = methods[index]
                .values()
                .map(HookMethod::decl)
                .collect::<Vec<_>>()
                .join("\n");
            body.push_str(&format!(
                "\n/// The hooks the migration from `{}` to `{}` declares: the\n/// conversions the framework cannot write itself. `operations(..)`\n/// requires them; a split builder registers them with `{}_migration`.\npub trait Migration: {RT}::MaybeSendSync + 'static {{\n{decls}}}\n",
                version.name,
                names[index + 1],
                version_module(&version.name),
            ));
        }
        out.push_str(&format!(
            "\n    /// Release `{}`, as it declared its operations and shapes.\n    pub mod {} {{\n{}    }}\n",
            version.name,
            version_module(&version.name),
            indent(&body, 2)
        ));
    }

    // The current release's module: the service's own types, under the
    // name they keep when a later release freezes this one.
    let names = crate::server_api::type_names(service);
    let exports = if names.is_empty() {
        String::new()
    } else {
        format!(
            "        #[doc(no_inline)]\n        #[allow(unused_imports, deprecated)]\n        pub use super::super::{{{}}};\n",
            names.join(", ")
        )
    };
    out.push_str(&format!(
        "\n    /// Release `{name}`, the current one: the service's own types, by the\n    /// name they keep once a later release freezes this one. Hooks name\n    /// them so, and compile unchanged then.\n    pub mod {module} {{\n{exports}    }}\n",
        name = service.version,
        module = version_module(&service.version),
    ));
    out.push_str(&format!(
        "\n    #[allow(unused_imports)]\n    mod __conversions {{\n        use {RT}::versioning::Conversion;\n        pub(super) mod steps {{\n            use {RT}::versioning::{{Conversion, ErrorDowngrade, Seg, Transform, downgrade_to}};\n{steps}        }}\n        pub(super) mod chains {{\n            use {RT}::versioning::Conversion;\n{chains}        }}\n    }}\n"
    ));
    let older: Vec<String> = service
        .versions
        .iter()
        .map(|version| {
            format!(
                "({}, {}, &{}::SERVICE)",
                version_constant(&version.name),
                version
                    .sunset
                    .as_deref()
                    .map_or("None".to_owned(), |date| format!("Some({})", literal(date))),
                version_module(&version.name)
            )
        })
        .collect();
    out.push_str(&format!(
        "\n    /// The older versions, oldest first: sunset and release.\n    static OLDER: &[({RT}::versioning::ApiVersion, ::std::option::Option<&str>, &{RT}::ServiceInfo)] = &[{}];\n\n    pub(super) fn register(builder: {RT}::OperationsBuilder) -> {RT}::OperationsBuilder {{\n        builder\n            .versions(CURRENT, OLDER){registrations}\n    }}\n",
        older.join(", ")
    ));
    out.push_str(&registration(service, &methods, diagnostics));
    out.push_str("}\n");
    out
}

/// What an older release's module states about authorization
/// (docs/permissions.md §7.3). A converted operation states nothing: its
/// requests are authorized by the current requirements, which bind the
/// current input they are converted to. An operation the next release
/// removes is served by a legacy handler on this release's input, so it
/// keeps its own requirements and `CHECKS`, naming the current
/// `permissions` statics. Returns whether the module then reads them, as
/// `super::super::permissions`: the service module's, two levels up.
///
/// The projection has mapped a restored operation's requirements to the
/// current permissions already, and the compiler refuses one it cannot map;
/// the frozen release's are mapped again here, so an edited IR is reported
/// rather than served with a requirement nothing checks.
fn older_requirements(
    current: &Service,
    module: &mut Service,
    version: &crucible_ir::ir::ApiVersion,
    diagnostics: &mut Diagnostics,
) -> bool {
    let removed: BTreeSet<&ShapeId> = version
        .steps
        .iter()
        .filter_map(|step| match step {
            VersionStep::Hooked {
                hook: Hook::RemoveOperation { operation },
                ..
            } => Some(operation),
            _ => None,
        })
        .collect();
    let frozen: &Service = &version.release;
    let old = &frozen.permissions;
    module.permissions = Default::default();
    module.permission_types = None;
    let mut kept = false;
    for operation in &mut module.operations {
        if !removed.contains(&operation.id) {
            operation.requirements = Default::default();
            continue;
        }
        if let Some(released) = frozen.operations.iter().find(|op| op.id == operation.id) {
            operation.requirements = released.requirements.clone();
        }
        let (id, name) = (operation.id.clone(), operation.name().to_owned());
        if let crucible_ir::ir::Requirements::List { clauses, .. }
        | crucible_ir::ir::Requirements::Partial { clauses, .. } = &mut operation.requirements
        {
            for clause in clauses.iter_mut() {
                match current_permission(current, old, clause) {
                    Ok((resource, symbol)) => {
                        clause.resource = resource;
                        clause.permission = symbol;
                    }
                    Err(problem) => diagnostics.push(
                        &id,
                        format!(
                            "release `{}` serves `{name}` with a legacy handler, which requires {problem}",
                            version.name,
                        ),
                    ),
                }
            }
        }
        kept |= !matches!(
            operation.requirements,
            crucible_ir::ir::Requirements::Undeclared
        );
    }
    if kept {
        module.permissions = current.permissions.clone();
    }
    kept
}

/// The current permission an older requirement names, as the projection
/// maps a restored operation's (`crucible_ir::versions::current_permission`).
fn current_permission(
    current: &Service,
    old: &BTreeMap<ShapeId, crucible_ir::ir::ResourcePermissions>,
    clause: &crucible_ir::ir::Requirement,
) -> Result<(ShapeId, String), String> {
    crucible_ir::versions::current_permission(&current.permissions, old, clause)
}

/// The `Migrations` trait every hook adds up to, and the builder methods
/// that register them.
fn registration(service: &Service, methods: &Methods, diagnostics: &mut Diagnostics) -> String {
    let hooked: Vec<(usize, String)> = methods
        .iter()
        .enumerate()
        .filter(|(_, methods)| !methods.is_empty())
        .map(|(index, _)| (index, version_module(&service.versions[index].name)))
        .collect();
    let operation_methods: BTreeSet<String> = service
        .operations
        .iter()
        .map(|op| function(op.name()))
        .collect();
    for name in ["migrations".to_owned()].into_iter().chain(
        hooked
            .iter()
            .map(|(_, module)| format!("{module}_migration")),
    ) {
        if operation_methods.contains(&name) {
            diagnostics.push(
                &service.id,
                format!("an operation's builder method `{name}` collides with the migration hooks' method"),
            );
        }
    }
    let bounds: Vec<String> = hooked
        .iter()
        .map(|(_, module)| format!("{module}::Migration"))
        .collect();
    let mut out = String::new();
    if bounds.is_empty() {
        out.push_str(
            "\n    /// No migration needs a hook.\n    pub trait Migrations {}\n    impl<T: ?Sized> Migrations for T {}\n",
        );
    } else {
        out.push_str(&format!(
            "\n    /// Every migration's hooks, for a service that writes them on one type.\n    pub trait Migrations: {bounds} {{}}\n    impl<T: {bounds}> Migrations for T {{}}\n",
            bounds = bounds.join(" + ")
        ));
    }
    let mut register_all = "builder".to_owned();
    let mut builder_methods = String::new();
    for (index, module) in &hooked {
        let hooks: String = methods[*index]
            .values()
            .map(|method| method.register.as_str())
            .collect();
        out.push_str(&format!(
            "\n    fn {module}_hooks<S: {module}::Migration>(builder: {RT}::OperationsBuilder, implementation: ::std::sync::Arc<S>) -> {RT}::OperationsBuilder {{\n        builder{hooks}\n    }}\n"
        ));
        register_all = format!("{module}_hooks({register_all}, implementation.clone())");
        builder_methods.push_str(&format!(
            "\n        /// Serves the hooks of the migration from `{}`.\n        pub fn {module}_migration<S: {module}::Migration>(self, implementation: ::std::sync::Arc<S>) -> Self {{\n            Self({module}_hooks(self.0, implementation))\n        }}\n",
            service.versions[*index].name
        ));
    }
    out.push_str(&format!(
        "\n    #[allow(unused_variables)]\n    fn hooks<S: Migrations + {RT}::MaybeSendSync + 'static>(builder: {RT}::OperationsBuilder, implementation: ::std::sync::Arc<S>) -> {RT}::OperationsBuilder {{\n        {register_all}\n    }}\n\n    impl super::OperationsBuilder {{\n        /// Serves every migration's hooks with one implementation.\n        pub fn migrations<S: Migrations + {RT}::MaybeSendSync + 'static>(self, implementation: ::std::sync::Arc<S>) -> Self {{\n            Self(hooks(self.0, implementation))\n        }}\n{builder_methods}    }}\n"
    ));
    out
}

/// Where version `index`'s types are, seen from the `versions` module. The
/// current version's are its module's re-exports of the service's own
/// types: hooks name them by the module they keep once a later release
/// freezes this one, so a hook written now compiles unchanged then.
fn module_path(models: &[&Service], current: &Service, index: usize) -> String {
    if index + 1 == models.len() {
        format!("{}::", version_module(&current.version))
    } else {
        format!("{}::", version_module(&current.versions[index].name))
    }
}

/// The Rust type of shape `id` in version `index`'s model, seen from the
/// `versions` module and from inside a version's module.
fn type_paths(
    models: &[&Service],
    current: &Service,
    index: usize,
    id: &ShapeId,
) -> (String, String) {
    let prefix = module_path(models, current, index);
    (
        crate::types::rust_type(models[index], id, &prefix),
        crate::types::rust_type(models[index], id, &format!("super::{prefix}")),
    )
}

/// The registry key of a hook, which also names it when it is missing.
fn hook_key(current: &Service, step: usize, method: &str) -> String {
    format!(
        "versions::{}::Migration::{method}",
        version_module(&current.versions[step].name)
    )
}

/// Records hook `method` of the migration from version `step`, converting
/// `input` (a value of version `from`) into `output` (of version `to`), for
/// `operation`, whose values reach it.
#[allow(clippy::too_many_arguments)]
fn hook_method(
    models: &[&Service],
    current: &Service,
    methods: &mut Methods,
    step: usize,
    method: &str,
    doc: &str,
    input: (usize, &ShapeId),
    output: (usize, &ShapeId),
    is_async: bool,
    operation: &ShapeId,
    diagnostics: &mut Diagnostics,
) -> String {
    let key = hook_key(current, step, method);
    let (input_outer, input_inner) = type_paths(models, current, input.0, input.1);
    let (_, output_inner) = type_paths(models, current, output.0, output.1);
    let (returns, wait) = if is_async {
        (
            format!(
                "impl ::std::future::Future<Output = {RT}::Result<{output_inner}>> + {RT}::MaybeSend"
            ),
            ".await",
        )
    } else {
        (format!("{RT}::Result<{output_inner}>"), "")
    };
    let signature = format!("    fn {method}(&self, value: {input_inner}) -> {returns};\n");
    if let Some(existing) = methods[step].get_mut(method) {
        if existing.doc != doc || existing.signature != signature {
            collision(current, step, method, input.1, diagnostics);
        } else {
            existing.operations.insert(operation.name().to_owned());
        }
        return key;
    }
    let register = format!(
        "\n            .hook({key}, ::std::sync::Arc::new({{\n                let implementation = implementation.clone();\n                move |value| {{\n                    let implementation = implementation.clone();\n                    ::std::boxed::Box::pin(async move {{\n                        let value: {input_outer} = {RT}::versioning::hook_input({key}, value)?;\n                        let value = implementation.{method}(value){wait}?;\n                        {RT}::versioning::hook_output({key}, value)\n                    }})\n                }}\n            }}))",
        key = literal(&key),
    );
    methods[step].insert(
        method.to_owned(),
        HookMethod {
            doc: doc.to_owned(),
            signature,
            operations: BTreeSet::from([operation.name().to_owned()]),
            register,
        },
    );
    key
}

/// Records the handler that serves `operation` at version `last` and
/// older, the last version that had it; returns its key.
fn legacy(
    models: &[&Service],
    last: usize,
    operation: &Operation,
    methods: &mut Methods,
    diagnostics: &mut Diagnostics,
) -> String {
    let current = models[models.len() - 1];
    let old = models[last];
    let method = function(operation.name());
    let key = hook_key(current, last, &method);
    if methods[last].contains_key(&method) {
        // The same operation's handler, recorded for an older version, or
        // a hook that happens to share its name.
        let register = &methods[last][&method].register;
        if !register.contains(".add_legacy::<") && !register.contains(".add_legacy_stream::<") {
            collision(current, last, &method, &operation.id, diagnostics);
        }
        return key;
    }
    let module = version_module(&current.versions[last].name);
    let input = operation
        .input
        .as_ref()
        .map(|id| old.name_of(id).to_owned());
    let output = operation.output.as_ref().map_or("()".to_owned(), |id| {
        format!("super::{module}::{}", old.name_of(id))
    });
    let (output, add) = if operation.response_mode == ResponseMode::ServerStream {
        (
            format!("::crucible_server_runtime_rust::EventStream<{output}>"),
            "add_legacy_stream",
        )
    } else {
        (output, "add_legacy")
    };
    let (param, call) = match &input {
        Some(input) => (
            format!(", input: super::{module}::{input}"),
            format!(
                "|implementation, input| async move {{ implementation.{method}(input).await }}"
            ),
        ),
        None => (
            String::new(),
            format!("|implementation, _| async move {{ implementation.{method}().await }}"),
        ),
    };
    let doc = format!(
        "Serves `{}`, which the next version removed, for this version and older.",
        operation.name()
    );
    let signature = format!(
        "    fn {method}(&self{param}) -> impl ::std::future::Future<Output = {RT}::Result<{output}>> + {RT}::MaybeSend;\n"
    );
    let register = format!(
        "\n            .{add}::<{module}::{name}, S, _>({constant}, &{module}::SERVICE, implementation.clone(), {call})",
        name = operation.name(),
        constant = version_constant(&current.versions[last].name),
    );
    methods[last].insert(
        method,
        HookMethod {
            doc,
            signature,
            operations: BTreeSet::new(),
            register,
        },
    );
    key
}

/// Model equality is necessary, but a native value must also survive the
/// removed JSON round trip unchanged. Keep unproven scalar codecs on the old
/// path (non-finite f64 serializes as null; optional document Some(Null)
/// decodes as None). A positive list
/// also makes a future scalar representation conservatively keep conversion.
fn identity_representation(shape: &Shape) -> bool {
    use crucible_ir::ir::SimpleKind;

    match shape {
        Shape::Simple(value) => matches!(
            value.kind,
            SimpleKind::Boolean
                | SimpleKind::String
                | SimpleKind::Byte
                | SimpleKind::Short
                | SimpleKind::Integer
                | SimpleKind::Long
                | SimpleKind::Blob
        ),
        _ => true,
    }
}

fn operation<'a>(service: &'a Service, id: &ShapeId) -> Option<&'a Operation> {
    service
        .operations
        .iter()
        .find(|operation| &operation.id == id)
}

fn present(service: &Service, id: Option<&ShapeId>) -> Option<ShapeId> {
    id.filter(|id| service.shape(id).is_some()).cloned()
}

fn constant_name(operation: &Operation) -> String {
    constant(operation.name())
}

/// `2026-09-04` as `V2026_09_04`.
pub(crate) fn version_constant(name: &str) -> String {
    let mut out: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    if !out.starts_with(|c: char| c.is_ascii_alphabetic()) {
        out.insert(0, 'V');
    }
    out
}

/// `2026-09-04` as `v2026_09_04`.
fn version_module(name: &str) -> String {
    crate::names::escape_identifier(&version_constant(name).to_ascii_lowercase())
}

fn indent(code: &str, levels: usize) -> String {
    let pad = "    ".repeat(levels);
    code.lines()
        .map(|line| {
            if line.is_empty() {
                "\n".to_owned()
            } else {
                format!("{pad}{line}\n")
            }
        })
        .collect()
}

/// Two hooked steps of one migration need one method name for different
/// conversions.
fn collision(
    current: &Service,
    step: usize,
    method: &str,
    subject: &ShapeId,
    diagnostics: &mut Diagnostics,
) {
    diagnostics.push(
        subject,
        format!(
            "two steps of the migration from `{}` need a hook named `{method}` for different conversions; rename one of the shapes to tell them apart",
            current.versions[step].name
        ),
    );
}
