use crate::checker::Checker;
use crate::direction::Direction;
use crate::{Config, Report, Severity};
use crucible_ir::ir::{Member, Service};
use crucible_ir::{Audience, ShapeId};
use std::collections::{BTreeMap, BTreeSet};

/// Members renamed between two releases: `(old structure, old member)` to
/// `(new structure, new member)`.
pub type Renames = BTreeMap<(ShapeId, String), (ShapeId, String)>;

/// Whether a migration can copy a response member's JSON from a newer
/// producer into an older member, including nested shapes.
pub fn output_member_compatible(old: (&Service, &Member), new: (&Service, &Member)) -> bool {
    let mut checker = Checker {
        old: old.0,
        new: new.0,
        external_old: None,
        full_new: new.0,
        renames: &Renames::new(),
        retypes: &BTreeMap::new(),
        severity: Severity::Error,
        report: Report::default(),
        seen: BTreeSet::new(),
    };
    checker.member(
        &old.1.target,
        &new.1.target,
        old.1,
        new.1,
        Direction::Output,
        None,
    );
    !checker.report.has_errors()
}

/// Compare old clients against a new service, and optionally the model's SDK symbols.
/// Unsupported wire families produce a finding instead of a compatibility pass.
pub fn diff(old: &Service, new: &Service, config: &Config) -> Report {
    diff_renamed(old, new, config, &Renames::new())
}

/// [`diff`], with members a migration renamed compared with their new
/// names: a renamed member is checked like any other (presence, default,
/// type, constraints), so the rename accounts for its name alone.
pub fn diff_renamed(old: &Service, new: &Service, config: &Config, renames: &Renames) -> Report {
    diff_migrated(old, new, config, renames, &BTreeMap::new())
}

/// Like [`diff_renamed`], with validated whole-member retype hooks identified by
/// their old and new member ids. An enum-to-enum retype's wire break is
/// reported as a type change on that member for the migration to cover.
pub fn diff_migrated(
    old: &Service,
    new: &Service,
    config: &Config,
    renames: &Renames,
    retypes: &BTreeMap<ShapeId, ShapeId>,
) -> Report {
    // A visibility-only change can remove a member from a published contract
    // while leaving it on the server and in internal SDKs. Use the baseline
    // audience to identify published members, even if the new model can no
    // longer be projected (for example, it hides a required member).
    // If the baseline projection is refused, it has no external contract.
    let external_old = crucible_ir::project(old, Audience::External).ok();
    let mut checker = Checker {
        old,
        new,
        external_old: external_old.as_ref(),
        full_new: new,
        renames,
        retypes,
        severity: config.compatibility.severity,
        report: Report::default(),
        seen: BTreeSet::new(),
    };
    let compatibility = &config.compatibility;
    if compatibility.wire.value {
        checker.severity = compatibility.wire.severity_in(compatibility.severity);
        checker.wire();
        checker.permissions_wire();
        checker.roles_wire();
        // Channel frames do not go through HTTP release migrations.
        let mut channels = Checker {
            renames: &Renames::new(),
            retypes: &BTreeMap::new(),
            report: std::mem::take(&mut checker.report),
            seen: BTreeSet::new(),
            ..checker
        };
        channels.channels_wire();
        checker.report = channels.report;
    }
    if compatibility.sdk_source.value {
        // SDKs are generated from the client view, without the operations a
        // third party calls (decision 81): an operation that becomes
        // sender-signed leaves every SDK, with the types only it reached.
        let old_view = crucible_ir::client_view(old);
        let new_view = crucible_ir::client_view(new);
        let external_sdk_old = external_old.as_ref().map(crucible_ir::client_view);
        let mut sdk = Checker {
            old: &old_view,
            new: &new_view,
            external_old: external_sdk_old.as_ref(),
            full_new: new,
            renames,
            retypes,
            severity: compatibility.sdk_source.severity_in(compatibility.severity),
            report: std::mem::take(&mut checker.report),
            seen: BTreeSet::new(),
        };
        sdk.sdk();
        sdk.permissions_sdk();
        sdk.roles_sdk();
        checker.report = sdk.report;
    }
    checker.report.finish(config)
}
