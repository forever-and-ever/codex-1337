//! Tracks direct launch permission choices separately from configuration defaults.
//! Omitted choices let app-server restore the destination task's saved settings.

use crate::InitialApprovalPreset;
use crate::legacy_core::config::Config;
use crate::legacy_core::config::ConfigOverrides;
use codex_config::ConfigLayerSource;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ResumePermissions {
    pub approval_policy: bool,
    pub approvals_reviewer: bool,
    pub profile: bool,
    pub workspace_roots: bool,
}

impl ResumePermissions {
    pub(crate) fn from_overrides(config: &Config, overrides: &ConfigOverrides) -> Self {
        let has = |path: &str| {
            config.config_layer_stack.layers_high_to_low().any(|layer| {
                matches!(layer.name, ConfigLayerSource::SessionFlags)
                    && path
                        .split('.')
                        .try_fold(&layer.config, |value, key| value.get(key))
                        .is_some()
            })
        };
        Self {
            approval_policy: overrides.approval_policy.is_some() || has("approval_policy"),
            approvals_reviewer: overrides.approvals_reviewer.is_some() || has("approvals_reviewer"),
            profile: overrides.sandbox_mode.is_some()
                || overrides.permission_profile.is_some()
                || overrides.default_permissions.is_some()
                || has("default_permissions")
                || has("sandbox_mode")
                || has("sandbox_workspace_write")
                || has("permissions")
                || has("network"),
            // A resume root list replaces every saved root. Neither --cd nor --add-dir
            // supplies that list.
            workspace_roots: overrides.workspace_roots.is_some()
                || has("sandbox_workspace_write.writable_roots"),
        }
    }

    pub(crate) const PRESET: Self = Self {
        workspace_roots: false,
        ..Self::CURRENT_CONFIG
    };

    pub(crate) const CURRENT_CONFIG: Self = Self {
        approval_policy: true,
        approvals_reviewer: true,
        profile: true,
        workspace_roots: true,
    };
}

pub(crate) enum InitialResumePreset {
    Direct(Box<Config>),
    Launch(Box<Config>),
    Browser(DeferredResumePreset),
}

#[derive(Clone)]
pub(crate) struct DeferredResumePreset {
    pub(crate) preset: InitialApprovalPreset,
    pub(crate) strict_config: bool,
}

pub(crate) fn scope_permissions(config: &Config, preset: Config) -> Config {
    let mut scoped = config.clone();
    scoped.permissions = preset.permissions;
    scoped.approvals_reviewer = preset.approvals_reviewer;
    scoped.requested_approvals_reviewer = preset.requested_approvals_reviewer;
    scoped.workspace_roots = preset.workspace_roots;
    scoped
}

impl ResumePermissions {
    pub(super) fn defaults(
        self,
        config: &Config,
        mode: crate::app_server_session::ThreadParamsMode,
    ) -> Option<codex_app_server_protocol::ThreadPermissionDefaults> {
        if mode == crate::app_server_session::ThreadParamsMode::Remote {
            return None;
        }
        let permissions = self
            .profile
            .then(|| config.permissions.permission_profile_for_launch())
            .flatten()
            .map(|profile| profile.id);
        let sandbox = if self.profile && permissions.is_none() {
            crate::app_server_session::sandbox_mode_from_permission_profile(
                &config.permissions.effective_permission_profile(),
                config.cwd.as_path(),
            )
        } else {
            None
        };
        let defaults = codex_app_server_protocol::ThreadPermissionDefaults {
            approval_policy: self
                .approval_policy
                .then(|| config.permissions.approval_policy.value().into()),
            approvals_reviewer: self.approvals_reviewer.then(|| {
                config
                    .requested_approvals_reviewer
                    .unwrap_or(config.approvals_reviewer)
                    .into()
            }),
            permissions,
            sandbox,
        };
        (defaults != codex_app_server_protocol::ThreadPermissionDefaults::default())
            .then_some(defaults)
    }
}
#[cfg(test)]
#[path = "resume_permissions_tests.rs"]
mod tests;
