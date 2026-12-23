//! Service-tier selection and model-catalog helpers for `ChatWidget`.

use super::ChatWidget;
use crate::app_command::AppCommand;
use crate::app_event::AppEvent;
use crate::bottom_pane::slash_commands::ServiceTierCommand;
use crate::service_tier_resolution;
use crate::status::StatusAccountDisplay;
use codex_features::Feature;
use codex_model_provider_info::OPENAI_PROVIDER_ID;
use codex_protocol::config_types::SERVICE_TIER_DEFAULT_REQUEST_VALUE;
use codex_protocol::config_types::ServiceTier;
use codex_protocol::openai_models::ModelPreset;
use codex_protocol::openai_models::ModelServiceTier;
use codex_protocol::openai_models::ReasoningEffort;
use codex_protocol::openai_models::SPEED_TIER_FAST;

pub(super) fn subscription_uses_standard_tier(config: &crate::legacy_core::config::Config) -> bool {
    config.model_provider_id == codex_model_provider_info::CLAUDE_SUBSCRIPTION_PROVIDER_ID
        || config
            .model_providers
            .get(&config.model_provider_id)
            .is_some_and(|provider| {
                provider.adapter
                    == codex_model_provider_info::ModelProviderAdapter::ClaudeSubscription
            })
}

pub(super) fn requested_service_tier(config: &crate::legacy_core::config::Config) -> Option<&str> {
    if subscription_uses_standard_tier(config) {
        Some(SERVICE_TIER_DEFAULT_REQUEST_VALUE)
    } else {
        config.service_tier.as_deref()
    }
}

impl ChatWidget {
    pub(crate) fn set_service_tier(&mut self, service_tier: Option<String>) {
        self.config.service_tier = service_tier;
        self.refresh_effective_service_tier();
        self.refresh_model_dependent_surfaces();
    }

    pub(crate) fn current_service_tier(&self) -> Option<&str> {
        self.effective_service_tier.as_deref()
    }

    pub(crate) fn configured_service_tier(&self) -> Option<String> {
        self.config.service_tier.clone()
    }

    pub(crate) fn service_tier_update_for_core(&self) -> Option<Option<String>> {
        // A queued OpenRouter speed write owns the tier of the following turn.
        if self.openrouter_speed_change_in_progress() {
            return None;
        }
        service_tier_resolution::service_tier_update_for_core(
            requested_service_tier(&self.config),
            self.local_settings.notices.fast_default_opt_out,
            self.config.features.get(),
            self.current_model(),
            &self.model_catalog.try_list_models().unwrap_or_default(),
        )
    }

    pub(super) fn fast_mode_enabled(&self) -> bool {
        self.config.features.enabled(Feature::FastMode)
    }

    pub(crate) fn can_toggle_fast_mode_from_keybinding(&self) -> bool {
        self.fast_mode_enabled()
            && self.current_model_fast_service_tier().is_some()
            && !self.is_user_turn_pending_or_running()
            && self.bottom_pane.no_modal_or_popup_active()
    }

    pub(crate) fn toggle_fast_mode_from_ui(&mut self) {
        let Some(fast_tier) = self.current_model_fast_service_tier() else {
            return;
        };
        self.toggle_service_tier_from_ui(fast_tier);
    }

    pub(crate) fn toggle_service_tier_from_ui(&mut self, command: ServiceTierCommand) {
        let next_tier = if self.current_service_tier() == Some(command.id.as_str()) {
            Some(SERVICE_TIER_DEFAULT_REQUEST_VALUE.to_string())
        } else {
            Some(command.id)
        };
        self.set_service_tier_selection(next_tier);
    }

    pub(super) fn model_speed_tiers<'a>(
        &'a self,
        model: &'a ModelPreset,
    ) -> impl Iterator<Item = &'a ModelServiceTier> {
        model.service_tiers.iter().filter(|tier| {
            !subscription_uses_standard_tier(&self.config)
                && self.config.features.service_tier_enabled(&tier.id)
        })
    }

    // The OpenAI API can accept explicit Flex requests even when the bundled
    // catalog omits Flex. Keep suggestions limited to advertised speeds.
    pub(super) fn allows_unadvertised_speed(&self, speed: &str) -> bool {
        speed == ServiceTier::Flex.request_value()
            && self.config.model_provider_id == OPENAI_PROVIDER_ID
            && self.status_account_display() == Some(&StatusAccountDisplay::ApiKey)
    }

    pub(crate) fn sync_model_commands(&mut self) {
        self.bottom_pane
            .set_persistent_command_description(self.persistent_command_description());
        self.refresh_persistent_indicator_for_time_tick();
        let commands = self.current_model_service_tier_commands();
        self.bottom_pane
            .set_service_tier_commands_enabled(!commands.is_empty());
        let mut speeds = crate::slash_command_settings::ModelSpeeds::new();
        let (selected_model, effort) = self.selected_model_and_effort();
        // All selection paths, including shortcuts and staged Cloud choices, refresh here.
        if let Some(effort) = effort
            && effort != ReasoningEffort::Persistent
        {
            self.effort_before_persistent
                .insert(self.active_mode_kind(), effort);
        }
        for model in self.model_catalog.models() {
            let tiers: Vec<_> = self
                .model_speed_tiers(model)
                .map(|tier| tier.id.clone())
                .collect();
            if model.model == selected_model {
                speeds.insert(None, tiers.clone());
            }
            if model.show_in_picker {
                speeds.insert(Some(model.model.clone()), tiers);
            }
        }
        let description = (!selected_model.is_empty()).then(|| {
            let model = self.model_display_name_for(&selected_model);
            format!("{model} · choose model and reasoning effort")
        });
        self.bottom_pane
            .set_model_commands(description, commands, speeds);
    }

    pub(super) fn available_model_service_tiers(&self) -> impl Iterator<Item = &ModelServiceTier> {
        // A Claude subscription always runs at the standard tier.
        let standard_only = subscription_uses_standard_tier(&self.config);
        let model = self.selected_model();
        self.model_catalog
            .models()
            .iter()
            .find(|preset| !standard_only && preset.model == model)
            .into_iter()
            .flat_map(|preset| &preset.service_tiers)
            .filter(|tier| {
                !subscription_uses_standard_tier(&self.config)
                    && self.config.features.service_tier_enabled(&tier.id)
            })
    }

    pub(crate) fn current_model_service_tier_commands(&self) -> Vec<ServiceTierCommand> {
        self.available_model_service_tiers()
            .map(|tier| ServiceTierCommand {
                id: tier.id.clone(),
                name: tier.name.to_lowercase(),
                description: tier.description.clone(),
            })
            .collect()
    }

    pub(super) fn set_service_tier_selection(&mut self, service_tier: Option<String>) {
        self.cancel_pending_speed_shortcut();
        self.set_service_tier(service_tier.clone());
        if self.session_draft.is_some() {
            return;
        }
        self.app_event_tx
            .send(AppEvent::CodexOp(AppCommand::override_turn_context(
                /*cwd*/ None,
                /*approval_policy*/ None,
                /*approvals_reviewer*/ None,
                /*permission_profile*/ None,
                /*active_permission_profile*/ None,
                /*model*/ None,
                /*effort*/ None,
                /*summary*/ None,
                Some(service_tier.clone()),
                /*collaboration_mode*/ None,
            )));
        self.app_event_tx
            .send(AppEvent::ServiceTierSelected { service_tier });
    }

    fn current_model_fast_service_tier(&self) -> Option<ServiceTierCommand> {
        self.current_model_service_tier_commands()
            .into_iter()
            .find(|tier| tier.name.eq_ignore_ascii_case(SPEED_TIER_FAST))
    }

    pub(super) fn selected_model_and_effort(&self) -> (String, Option<ReasoningEffort>) {
        (
            self.selected_model().to_owned(),
            self.current_reasoning_effort(),
        )
    }

    pub(super) fn selected_model(&self) -> &str {
        self.current_model()
    }

    pub(super) fn refresh_effective_service_tier(&mut self) {
        self.effective_service_tier = service_tier_resolution::effective_service_tier(
            requested_service_tier(&self.config),
            self.local_settings.notices.fast_default_opt_out,
            self.config.features.get(),
            self.current_model(),
            &self.model_catalog.try_list_models().unwrap_or_default(),
        );
    }
}
