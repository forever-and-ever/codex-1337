use super::ApprovalsReviewer;
use super::AskForApproval;
use super::Config;
use super::PermissionProfileSelection;
use super::RuntimePermissionProfileOverride;
use crate::legacy_core::config::PermissionProfileSnapshot;
use codex_protocol::models::ActivePermissionProfile;
use codex_protocol::models::PermissionProfile;

#[derive(Clone)]
pub(super) enum PermissionAuthority {
    Configured {
        profile: Box<RuntimePermissionProfileOverride>,
        approval_policy: AskForApproval,
        approvals_reviewer: ApprovalsReviewer,
    },
    Selected(PermissionProfileSelection),
}

impl PermissionAuthority {
    /// Saved history does not license a wider sandbox in a new directory.
    pub(super) fn preserve_on_directory_fork(
        &self,
        config: &mut Config,
        approval_selected: bool,
    ) -> Result<(), String> {
        let Self::Configured {
            profile,
            approval_policy,
            approvals_reviewer,
        } = self
        else {
            return Ok(());
        };
        let refused = || "Permission profile cannot be preserved by /cd.".to_string();
        let source = profile.permission_profile.file_system_sandbox_policy();
        if source.has_denied_read_restrictions() {
            return Err(refused());
        }
        if !approval_selected && !config.active_project.is_untrusted() {
            config
                .permissions
                .approval_policy
                .set(approval_policy.to_core())
                .map_err(|_| refused())?;
        }
        config
            .config_layer_stack
            .requirements()
            .approvals_reviewer
            .can_set(approvals_reviewer)
            .map_err(|_| refused())?;
        config.approvals_reviewer = *approvals_reviewer;
        let read_only = ActivePermissionProfile::read_only();
        if (profile.active_permission_profile.as_ref() == Some(&read_only)
            || source == PermissionProfile::read_only().file_system_sandbox_policy())
            && config.permissions.permission_profile() != &PermissionProfile::read_only()
        {
            if config
                .permissions
                .active_permission_profile()
                .is_some_and(|p| !p.id.starts_with(':'))
            {
                return Err(refused());
            }
            config
                .permissions
                .set_permission_profile_from_session_snapshot(PermissionProfileSnapshot::active(
                    PermissionProfile::read_only(),
                    read_only,
                ))
                .map_err(|_| refused())?;
        }
        Ok(())
    }

    pub(super) fn capture(config: &Config, selected: Option<PermissionProfileSelection>) -> Self {
        match selected {
            Some(selected) => Self::Selected(selected),
            None => Self::Configured {
                profile: Box::new(RuntimePermissionProfileOverride::from_config(config)),
                approval_policy: config.permissions.approval_policy.value().into(),
                approvals_reviewer: config.approvals_reviewer,
            },
        }
    }

    pub(super) fn selection(&self) -> Option<&PermissionProfileSelection> {
        match self {
            Self::Selected(selection) => Some(selection),
            Self::Configured { .. } => None,
        }
    }

    pub(super) fn matches(
        &self,
        config: &Config,
        pending: Option<&PermissionProfileSelection>,
    ) -> bool {
        match (self, pending) {
            (Self::Selected(expected), Some(actual)) => {
                expected.profile_id == actual.profile_id
                    && expected.approval_policy == actual.approval_policy
                    && expected.approvals_reviewer == actual.approvals_reviewer
            }
            // Confirmation retires the request without changing its effective authority.
            (Self::Selected(expected), None) => {
                config
                    .permissions
                    .active_permission_profile()
                    .is_some_and(|active| active.id == expected.profile_id)
                    && expected.approval_policy.is_none_or(|policy| {
                        config.permissions.approval_policy.value() == policy.to_core()
                    })
                    && expected
                        .approvals_reviewer
                        .is_none_or(|reviewer| config.approvals_reviewer == reviewer)
            }
            (
                Self::Configured {
                    profile,
                    approval_policy,
                    approvals_reviewer,
                },
                None,
            ) => {
                profile.matches_config(config)
                    && config.permissions.approval_policy.value() == approval_policy.to_core()
                    && config.approvals_reviewer == *approvals_reviewer
            }
            (Self::Configured { .. }, Some(_)) => false,
        }
    }
}
