//! The destination owns the choice. Only an ambient checkpoint accepts launch defaults.

use super::ConfigOverrides;
use codex_app_server_protocol::ApprovalsReviewer;
use codex_app_server_protocol::AskForApproval;
use codex_app_server_protocol::SandboxMode;
use codex_app_server_protocol::ThreadPermissionDefaults;
use codex_protocol::permission_origin::PermissionOrigin;
use std::collections::HashMap;

pub(super) fn selects_permissions(
    typed: &ConfigOverrides,
    config: Option<&HashMap<String, serde_json::Value>>,
) -> bool {
    typed.approval_policy.is_some()
        || typed.approvals_reviewer.is_some()
        || super::has_permission_override(config, typed)
        || config.is_some_and(|values| {
            values.keys().any(|key| {
                matches!(
                    key.split('.').next(),
                    Some(
                        "approval_policy"
                            | "approvals_reviewer"
                            | "sandbox_workspace_write"
                            | "permissions"
                            | "network"
                    )
                )
            })
        })
}

pub(super) fn resolve(
    saved: PermissionOrigin,
    defaults: Option<ThreadPermissionDefaults>,
    overrides: &mut ConfigOverrides,
    config: Option<&HashMap<String, serde_json::Value>>,
) -> PermissionOrigin {
    if selects_permissions(overrides, config) {
        return PermissionOrigin::Explicit;
    }
    if saved.accepts_launch_defaults()
        && let Some(defaults) = defaults
        && defaults != ThreadPermissionDefaults::default()
    {
        overrides.approval_policy = defaults.approval_policy.map(AskForApproval::to_core);
        overrides.approvals_reviewer = defaults.approvals_reviewer.map(ApprovalsReviewer::to_core);
        overrides.sandbox_mode = defaults.sandbox.map(SandboxMode::to_core);
        overrides.default_permissions = defaults.permissions;
        return PermissionOrigin::Explicit;
    }
    saved
}
