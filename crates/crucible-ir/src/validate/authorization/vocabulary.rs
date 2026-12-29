use std::collections::{BTreeMap, BTreeSet};

use super::{Checker, lower_camel, permission_value_valid};
use crate::ir::{Shape, Tier};
use crate::shape_id::ShapeId;

impl<'a> Checker<'a> {
    // ---- checks 1-5 ---------------------------------------------------------

    pub(super) fn vocabulary(&mut self) {
        let required = self.required();
        let mut names: BTreeMap<&str, &ShapeId> = BTreeMap::new();
        for (id, resource) in &self.service.permissions {
            if !lower_camel(&resource.name) {
                self.error(
                    "permissions.name",
                    id,
                    None,
                    format!(
                        "the authorization name `{}` is not lowerCamelCase; grants and audit records store it",
                        resource.name
                    ),
                );
            }
            if let Some(other) = names.insert(&resource.name, id) {
                self.error(
                    "permissions.name",
                    id,
                    None,
                    format!(
                        "`{}` and `{}` both have the authorization name `{}`; give one an `@authorizationName`",
                        other.name(),
                        id.name(),
                        resource.name
                    ),
                );
            }
            // Lowering reports it at the declaration, reached or not, and
            // knows which identifiers are the resource's own.
            if !self.complete && resource.identifiers.is_empty() {
                self.error(
                    "permissions.identifier",
                    id,
                    None,
                    format!(
                        "`{}` declares permissions but has no identifier; a permission is held on an instance, named by its identifiers",
                        id.name()
                    ),
                );
            }
            let mut symbols = BTreeSet::new();
            let mut values: BTreeMap<String, &str> = BTreeMap::new();
            for permission in &resource.permissions {
                let site = id.with_member(&permission.symbol);
                if !symbols.insert(permission.symbol.as_str()) {
                    self.error(
                        "permissions.duplicate",
                        &site,
                        None,
                        format!(
                            "`{}` declares the permission `{}` twice",
                            id.name(),
                            permission.symbol
                        ),
                    );
                }
                if !permission_value_valid(&permission.value) {
                    self.error(
                        "permissions.value",
                        &site,
                        None,
                        format!(
                            "{:?} is not a permission value: write lowercase-led segments of letters and digits, joined by `:`, with single `-` inside a segment, such as \"mail:send\" or \"api-key:manage\"",
                            permission.value
                        ),
                    );
                }
                match values.get(&permission.value.to_lowercase()) {
                    Some(other) if *other == permission.value => self.error(
                        "permissions.duplicate",
                        &site,
                        None,
                        format!("`{}` declares the value {:?} twice", id.name(), permission.value),
                    ),
                    Some(other) => self.error(
                        "permissions.duplicate",
                        &site,
                        None,
                        format!(
                            "{:?} differs from {other:?} only in case; values are compared case-sensitively, so one would be a different permission that reads as the same",
                            permission.value
                        ),
                    ),
                    None => {
                        values.insert(permission.value.to_lowercase(), &permission.value);
                    }
                }
                let named = required.contains(&(id, permission.symbol.as_str()));
                if let Some(primary) = &permission.alias_of {
                    match resource.permission(primary) {
                        None => self.error(
                            "permissions.alias",
                            &site,
                            None,
                            format!("`{}` is an alias of `{primary}`, which `{}` does not declare", permission.symbol, id.name()),
                        ),
                        Some(target) if target.alias_of.is_some() => self.error(
                            "permissions.alias",
                            &site,
                            None,
                            format!(
                                "`{}` is an alias of `{primary}`, itself an alias; name the primary `{}`",
                                permission.symbol,
                                target.alias_of.as_deref().unwrap_or_default()
                            ),
                        ),
                        Some(target) if target.tier != permission.tier => self.error(
                            "permissions.alias",
                            &site,
                            None,
                            format!(
                                "`{}` is an alias of `{primary}` but in another tier; an alias is in its primary's tier",
                                permission.symbol
                            ),
                        ),
                        Some(_) => {}
                    }
                    if permission.notes.deprecated.is_none() {
                        self.error(
                            "permissions.alias",
                            &site,
                            None,
                            format!(
                                "the alias `{}` must be `@deprecated`: it is kept for grants stored under {:?} until it is removed",
                                permission.symbol, permission.value
                            ),
                        );
                    }
                } else if permission.tier == Tier::Public && !named {
                    self.warning(
                        "permissions.unrequired",
                        &site,
                        None,
                        format!(
                            "no operation requires `{}`; declare it `@permissionOnly` if the service's policy checks it, or require it",
                            permission.symbol
                        ),
                    );
                }
            }
        }
    }

    // ---- check 6 ------------------------------------------------------------

    pub(super) fn permission_types(&mut self) {
        let Some(types) = &self.service.permission_types else {
            return;
        };
        let shape = &types.shape;
        let values: Vec<&str> = match self.service.shape(shape) {
            Some(Shape::Enum(e)) => e.values.iter().map(|v| v.value.as_str()).collect(),
            _ => {
                self.error(
                    "permissions.types",
                    shape,
                    None,
                    "`@permissionTypes` applies to a string enum",
                );
                return;
            }
        };
        let names: BTreeMap<&str, &ShapeId> = self
            .service
            .permissions
            .iter()
            .map(|(id, r)| (r.name.as_str(), id))
            .collect();
        // An enum clients see lists no internal resource: its value would
        // name one in every client's permission types. An internal service
        // has no external contract for it to reach.
        if let Some(Shape::Enum(e)) = self.service.shape(shape)
            && !e.internal
            && !self.service.internal
        {
            for value in e.values.iter().filter(|v| !v.internal) {
                if let Some(id) = names.get(value.value.as_str())
                    && self.service.resources.get(*id).is_some_and(|r| r.internal)
                {
                    self.error(
                        "permissions.types",
                        shape,
                        None,
                        format!(
                            "{:?} names `{}`, which is internal, and is part of the external contract: mark the value `internal`",
                            value.value,
                            id.name()
                        ),
                    );
                }
            }
        }
        for value in &values {
            if !names.contains_key(value) {
                let known = names.keys().map(|n| format!("`{n}`")).collect::<Vec<_>>();
                self.error(
                    "permissions.types",
                    shape,
                    None,
                    format!(
                        "{value:?} is not the authorization name of a resource that declares permissions{}",
                        if known.is_empty() {
                            String::new()
                        } else {
                            format!("; those are {}", known.join(", "))
                        }
                    ),
                );
            }
        }
        for excluded in &types.excluded {
            match self.service.permissions.get(excluded) {
                None => self.error(
                    "permissions.types",
                    shape,
                    None,
                    format!(
                        "`{}` is excluded but declares no permissions",
                        excluded.name()
                    ),
                ),
                Some(r) if values.contains(&r.name.as_str()) => self.error(
                    "permissions.types",
                    shape,
                    None,
                    format!(
                        "`{}` is excluded but {:?} is one of the values",
                        excluded.name(),
                        r.name
                    ),
                ),
                Some(_) => {}
            }
        }
        for (id, resource) in &self.service.permissions {
            let grantable = resource.permissions.iter().any(|p| {
                p.alias_of.is_none() && matches!(p.tier, Tier::Public | Tier::PermissionOnly)
            });
            if grantable
                && !values.contains(&resource.name.as_str())
                && !types.excluded.contains(id)
            {
                self.error(
                    "permissions.types",
                    shape,
                    None,
                    format!(
                        "`{}` has grantable permissions but {:?} is not a value; add `{} = {:?}`, or exclude it: `@permissionTypes(exclude: [{}])`",
                        id.name(),
                        resource.name,
                        resource.name,
                        resource.name,
                        id.name()
                    ),
                );
            }
        }
    }
}
