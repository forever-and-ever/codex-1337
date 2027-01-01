//! Named permission choices in the shared picker, using the server catalog and existing actions.

use super::*;
use crate::permission_discovery::PermissionDiscovery;
use codex_config::land_access::REVIEWED;
use codex_protocol::models::BUILT_IN_PERMISSION_PROFILE_WORKSPACE;

pub(super) fn permission_preset_description(preset: &ApprovalPreset) -> &'static str {
    match preset.id {
        "read-only" => "Read workspace files, with approval required for edits or internet access",
        "auto" => {
            "Read and edit workspace files and run commands, with approval required for internet access or edits outside the workspace"
        }
        "full-access" => {
            "Use with caution: Codex can edit files outside this workspace and access the internet without approval"
        }
        _ => preset.description,
    }
}

pub(crate) fn auto_review_available(config: &Config) -> bool {
    cyber_model_approval_reviewer(config) == Some(ApprovalsReviewer::AutoReview)
}

pub(crate) fn cyber_model_approval_reviewer(config: &Config) -> Option<ApprovalsReviewer> {
    let requirements = config.config_layer_stack.requirements();
    if requirements
        .approval_policy
        .can_set(&AskForApproval::OnRequest.to_core())
        .is_err()
    {
        return None;
    }

    let reviewer = if config.features.enabled(Feature::GuardianApproval)
        && requirements
            .approvals_reviewer
            .can_set(&ApprovalsReviewer::AutoReview)
            .is_ok()
    {
        ApprovalsReviewer::AutoReview
    } else {
        ApprovalsReviewer::User
    };
    requirements
        .approvals_reviewer
        .can_set(&reviewer)
        .is_ok()
        .then_some(reviewer)
}

impl PermissionDiscovery {
    pub(super) fn land_review(&self) -> bool {
        self.profiles.iter().any(|profile| profile.id == REVIEWED)
    }

    // The picker, inline selection and shortcuts use the same server capability.
    pub(super) fn presets(&self) -> Vec<ApprovalPreset> {
        let mut presets = builtin_approval_presets();
        if self.land_review() {
            presets.retain(|preset| preset.id != "read-only");
            for preset in &mut presets {
                if preset.id == "auto" {
                    preset.active_permission_profile.id = REVIEWED.to_owned();
                    preset.permission_profile = codex_config::land_access::reviewed_profile();
                }
            }
        }
        presets
    }
}

pub(super) fn review_label(preset: &ApprovalPreset, reviewer: ApprovalsReviewer) -> &'static str {
    match (preset.id, reviewer) {
        ("auto", ApprovalsReviewer::AutoReview) => APPROVE_FOR_ME_LABEL,
        ("auto", _) if preset.active_permission_profile.id == REVIEWED => "Ask me",
        ("auto", _) => ASK_FOR_APPROVAL_LABEL,
        _ => preset.label,
    }
}

impl ChatWidget {
    pub(super) fn try_select_permission_profile(
        &mut self,
        discovery: &PermissionDiscovery,
        profile_id: &str,
        requested_approval_policy: Option<AskForApproval>,
        requested_reviewer: Option<ApprovalsReviewer>,
    ) -> bool {
        let reviewer = match profile_id {
            ":approve-for-me" if !self.config.features.enabled(Feature::GuardianApproval) => {
                self.add_error_message(
                    "Approve for me is unavailable. Run `/permissions` to see available profiles."
                        .into(),
                );
                return false;
            }
            ":approve-for-me" => ApprovalsReviewer::AutoReview,
            _ => ApprovalsReviewer::User,
        };
        let profile_id = match profile_id {
            ":ask-for-approval" | ":approve-for-me" if discovery.land_review() => REVIEWED,
            ":ask-for-approval" | ":approve-for-me" => BUILT_IN_PERMISSION_PROFILE_WORKSPACE,
            ":read-only" | ":workspace" if discovery.land_review() => {
                self.add_error_message("Choose a reviewer with /permissions.".into());
                return false;
            }
            id => id,
        };
        let Some(profile) = discovery
            .profiles
            .iter()
            .find(|profile| profile.id == profile_id)
        else {
            self.add_error_message(format!(
                "Unknown permission profile `{profile_id}`. Run `/permissions` to see available profiles."
            ));
            return false;
        };
        let preset = discovery
            .presets()
            .into_iter()
            .find(|preset| preset.active_permission_profile.id == profile_id);
        let approval_policy = requested_approval_policy.or_else(|| {
            preset
                .as_ref()
                .map(|preset| AskForApproval::from(preset.approval))
        });
        let approvals_reviewer = requested_reviewer.or_else(|| preset.as_ref().map(|_| reviewer));
        if approvals_reviewer == Some(ApprovalsReviewer::AutoReview)
            && !self.config.features.enabled(Feature::GuardianApproval)
        {
            self.add_error_message(
                "Approve for me is unavailable. Run `/permissions` to see available profiles."
                    .into(),
            );
            return false;
        }
        if let Some(reason) = discovery.disabled_reason(
            profile_id,
            approval_policy,
            approvals_reviewer.map(Into::into),
        ) {
            self.add_error_message(format!(
                "Permission profile `{profile_id}` is unavailable: {reason}."
            ));
            return false;
        }
        let display_label = preset.as_ref().map_or(profile.id.as_str(), |preset| {
            review_label(preset, approvals_reviewer.unwrap_or(reviewer))
        });
        let selection = PermissionProfileSelection {
            profile_id: profile_id.to_string(),
            approval_policy,
            approvals_reviewer,
            display_label: display_label.to_string(),
        };
        if let Some(preset) = preset {
            let Some(action) = self
                .permission_mode_actions(
                    &preset,
                    display_label.to_string(),
                    approvals_reviewer.unwrap_or(reviewer),
                    /*profile_selection*/ Some(selection),
                    /*return_to_permissions*/ true,
                )
                .into_iter()
                .next()
            else {
                return false;
            };
            action(&self.app_event_tx);
            return true;
        }
        self.app_event_tx
            .send(AppEvent::SelectPermissionProfile(selection));
        true
    }

    pub(super) fn open_permission_profiles_popup(&mut self, discovery: PermissionDiscovery) {
        let active_profile_id = self
            .config
            .permissions
            .active_permission_profile()
            .map(|profile| profile.id);
        let land = discovery.land_review();
        let presets = discovery.presets();
        let mut items = Vec::new();
        for preset in presets
            .iter()
            .filter(|p| p.id == "auto")
            .chain(presets.iter().rev().filter(|p| p.id != "auto"))
        {
            for reviewer in [ApprovalsReviewer::User, ApprovalsReviewer::AutoReview] {
                if reviewer == ApprovalsReviewer::AutoReview
                    && (preset.id != "auto"
                        || !self.config.features.enabled(Feature::GuardianApproval))
                {
                    continue;
                }
                let description = match (land, preset.id, reviewer) {
                    (true, "auto", ApprovalsReviewer::User) => {
                        "Ask before actions that need review"
                    }
                    (true, "auto", _) => "Guardian reviews actions for you",
                    (true, "full-access", _) => "No routine approvals inside this land",
                    (_, _, ApprovalsReviewer::AutoReview) => AUTO_REVIEW_DESCRIPTION,
                    _ => permission_preset_description(preset),
                };
                items.push(self.builtin_permission_mode_selection_item(
                    &discovery,
                    preset,
                    description,
                    reviewer,
                ));
            }
        }
        items.extend(
            discovery
                .profiles
                .iter()
                .filter(|profile| !profile.id.starts_with(':'))
                .map(|profile| {
                    Self::permission_profile_selection_item(
                        &profile.id,
                        &profile.id,
                        profile
                            .description
                            .as_deref()
                            .unwrap_or("Configured permission profile"),
                        active_profile_id.as_deref(),
                        discovery.disabled_reason(
                            &profile.id,
                            /*approval*/ None,
                            /*reviewer*/ None,
                        ),
                    )
                }),
        );

        if discovery.profiles.is_empty() {
            items.clear();
        }
        if let Some(id) = active_profile_id.as_deref()
            && !discovery.profiles.iter().any(|profile| profile.id == id)
            && !items.iter().any(|item| item.is_current)
        {
            items.push(Self::permission_profile_selection_item(
                id,
                id,
                "Current permission profile",
                Some(id),
                Some("Not available on this server".to_string()),
            ));
        }
        self.bottom_pane.show_selection_view(SelectionViewParams {
            view_id: Some(super::permission_discovery::VIEW_ID),
            items,
            title: Some(
                if land {
                    "Action review"
                } else {
                    "Update Model Permissions"
                }
                .to_string(),
            ),
            subtitle: discovery
                .profiles
                .is_empty()
                .then(|| "No permission profiles returned by the server.".to_string()),
            ..SelectionViewParams::picker()
        });
    }

    fn builtin_permission_mode_selection_item(
        &self,
        discovery: &PermissionDiscovery,
        preset: &ApprovalPreset,
        description: &str,
        approvals_reviewer: ApprovalsReviewer,
    ) -> SelectionItem {
        let label = review_label(preset, approvals_reviewer);
        let id = preset.active_permission_profile.id.as_str();
        let approval_policy = AskForApproval::from(preset.approval);
        let active_profile_id = self
            .config
            .permissions
            .active_permission_profile()
            .map(|profile| profile.id);
        let current_approval =
            AskForApproval::from(self.config.permissions.approval_policy.value());
        let current_reviewer = self.config.approvals_reviewer;
        let profile_id = id.to_string();
        let selection = PermissionProfileSelection {
            profile_id,
            approval_policy: Some(approval_policy),
            approvals_reviewer: Some(approvals_reviewer),
            display_label: label.to_string(),
        };
        SelectionItem {
            name: label.to_string(),
            description: Some(description.to_string()),
            is_current: active_profile_id.as_deref().map_or_else(
                || {
                    Self::preset_matches_current(
                        current_approval,
                        self.config.permissions.permission_profile(),
                        self.config.cwd.as_path(),
                        preset,
                    )
                },
                |active| active == id,
            ) && current_approval == approval_policy
                && current_reviewer == approvals_reviewer,
            actions: self.permission_mode_actions(
                preset,
                label.to_string(),
                approvals_reviewer,
                Some(selection),
                /*return_to_permissions*/ true,
            ),
            dismiss_on_select: true,
            disabled_reason: discovery.disabled_reason(
                id,
                Some(approval_policy),
                Some(approvals_reviewer.into()),
            ),
            ..Default::default()
        }
    }

    fn permission_profile_selection_item(
        label: &str,
        id: &str,
        description: &str,
        active_profile_id: Option<&str>,
        disabled_reason: Option<String>,
    ) -> SelectionItem {
        let id_for_action = id.to_string();
        let selection = PermissionProfileSelection {
            profile_id: id_for_action.clone(),
            approval_policy: None,
            approvals_reviewer: None,
            display_label: id_for_action,
        };
        SelectionItem {
            name: label.to_string(),
            description: Some(description.to_string()),
            is_current: active_profile_id == Some(id),
            actions: Self::permission_profile_selection_actions(selection),
            dismiss_on_select: true,
            disabled_reason,
            ..Default::default()
        }
    }
}
