//! Only the server which owns the land listener can offer land-wide review.
//! Neither a config file nor a saved chat can put a process in a land.
use std::sync::OnceLock;

use codex_config::ConfigLayerStack;
use codex_config::land_access::REVIEWED;
use codex_protocol::models::PermissionProfile;

use super::permission_profile_catalog::permission_profile_is_allowed;
use super::permissions::BUILT_IN_READ_ONLY_PROFILE;
use super::permissions::BUILT_IN_WORKSPACE_PROFILE;

static WORKER: OnceLock<()> = OnceLock::new();

pub fn install_worker() {
    WORKER.get_or_init(|| ());
}

pub(crate) fn profile_id() -> Option<&'static str> {
    WORKER.get().map(|()| REVIEWED)
}

pub(crate) fn owns_files(profile: &PermissionProfile) -> bool {
    profile_id().is_some()
        && (matches!(profile, PermissionProfile::Disabled)
            || profile == &codex_config::land_access::reviewed_profile())
}

/// Only upgrade stock checkpoints. In particular a custom read-only profile
/// can have deliberately limited roots, even if it allows no writes.
pub(super) fn restore(
    layers: &ConfigLayerStack,
    saved: &mut Option<String>,
    unnamed: &mut Option<PermissionProfile>,
) {
    if profile_id().is_none() {
        return;
    }
    let old = match (saved.as_deref(), unnamed.as_ref()) {
        (Some(BUILT_IN_WORKSPACE_PROFILE | BUILT_IN_READ_ONLY_PROFILE), None) => true,
        (None, Some(profile)) => {
            profile == &PermissionProfile::read_only()
                || profile == &PermissionProfile::workspace_write()
        }
        _ => false,
    };
    if old
        && permission_profile_is_allowed(
            layers,
            REVIEWED,
            &codex_config::land_access::reviewed_profile(),
        )
    {
        *saved = Some(REVIEWED.to_owned());
        *unnamed = None;
    }
}
