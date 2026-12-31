//! A fresh launch is a composer, not a server conversation, until it receives work.

use super::AppEvent;
use super::Arc;
use super::ChatWidget;
use super::Insets;
use super::Line;
use super::RenderableExt;
use super::RenderableItem;
use super::SlashCommand;
use super::Stylize;
use codex_app_server_protocol::DraftModel;
use std::collections::HashMap;
use uuid::Uuid;

mod admission;

pub(crate) type SessionDraft = admission::Phase<codex_protocol::sign_in_required::AccountProvider>;

#[derive(Clone, Default, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct DraftContext {
    pub(crate) name: Option<String>,
    pub(crate) source: Option<codex_app_server_protocol::ThreadStartSource>,
    pub(crate) remote_cwd: Option<std::path::PathBuf>,
    pub(crate) profile: Option<crate::app_event::PermissionProfileSelection>,
    pub(crate) accounts: Option<HashMap<String, String>>,
}

impl DraftContext {
    pub(crate) fn account(&self, provider: &str) -> Option<&str> {
        self.accounts.as_ref()?.get(provider).map(String::as_str)
    }

    pub(crate) fn select(&mut self, provider: &str, id: String) {
        self.accounts
            .get_or_insert_default()
            .insert(provider.to_owned(), id);
    }
}

impl ChatWidget {
    pub(super) fn defer_draft_command(&mut self, command: SlashCommand) -> bool {
        if self.session_draft.is_none() {
            return false;
        }
        match command {
            SlashCommand::Review
            | SlashCommand::Farm
            | SlashCommand::FarmFresh
            | SlashCommand::Btw => {}
            SlashCommand::Archive
            | SlashCommand::Unload
            | SlashCommand::Delete
            | SlashCommand::Fork
            | SlashCommand::Compact
            | SlashCommand::Recap
            | SlashCommand::Export
            | SlashCommand::PlanReview
            | SlashCommand::Context
            | SlashCommand::Pins
            | SlashCommand::Alarms
            | SlashCommand::Comms
            | SlashCommand::ContextRole
            | SlashCommand::Ps
            | SlashCommand::Stop
            | SlashCommand::Rollout => {
                self.add_error_message(format!(
                    "/{} needs an existing conversation.",
                    command.command()
                ));
                return true;
            }
            _ => return false,
        }
        // Inline-argument and validation-sensitive commands leave their full draft in the
        // composer. Only a consumed bare command must be restored before confirming startup.
        if self.bottom_pane.composer_text().is_empty() {
            let message =
                self.user_message_from_submission(format!("/{}", command.command()), Vec::new());
            self.restore_user_message_to_composer(message);
        }
        self.input_queue_frontend.startup_submission =
            Some(self.bottom_pane.composer_draft_snapshot());
        self.request_draft_session();
        true
    }

    pub(super) fn request_usage(&mut self, args: String) {
        self.app_event_tx.send(AppEvent::Usage { args });
    }

    pub(crate) fn request_draft_session(&mut self) {
        let Some(draft) = self.session_draft.as_mut() else {
            return;
        };
        match draft.submit() {
            admission::Action::Start => self.app_event_tx.send(AppEvent::StartDraftSession),
            admission::Action::Recover => {
                self.restore_draft_input();
                self.add_error_message(
                    "Choose a working model or login with /model or /account.".into(),
                );
            }
            admission::Action::Wait => {}
        }
        self.request_redraw();
    }

    pub(crate) fn fail_draft_lookup(&mut self, error: String) {
        self.restore_draft_input();
        self.session_draft = Some(SessionDraft::Unavailable);
        self.refresh_status_line();
        self.add_error_message(error);
    }

    pub(crate) fn edit_session_draft(&mut self, remote_default: Option<&std::path::Path>) {
        self.session_draft = Some(SessionDraft::Editing);
        // Show the same selection as thread/start. Do not load a local
        // configuration from what is a path on another computer.
        if self.draft_context.remote_cwd.is_none() {
            self.draft_context.remote_cwd = remote_default.map(std::path::Path::to_path_buf);
        }
        if let Some(path) = self.draft_context.remote_cwd.as_deref()
            && let Ok(cwd) = super::PathUri::from_host_native_path(path)
        {
            self.current_cwd = cwd;
            self.refresh_status_line();
        }
    }

    pub(crate) fn restore_session_draft(&mut self) {
        self.session_draft = Some(SessionDraft::Editing);
        self.restore_draft_input();
    }

    fn restore_draft_input(&mut self) {
        self.cancel_startup_submission();
        if let Some(composer) = self.drain_pending_messages_for_restore() {
            self.restore_composer_state(composer);
        }
        self.input_queue.recovered_queue = false;
        self.set_queue_submissions_until_session_configured(/*queue*/ false);
        self.refresh_pending_input_preview();
    }

    pub(crate) fn draft_account_id(&self, provider: &str) -> Option<&str> {
        self.session_draft?;
        self.draft_context.account(provider)
    }

    pub(crate) fn draft_model(&self) -> DraftModel {
        DraftModel {
            provider: self.config.model_provider_id.clone(),
            model: self.current_model().to_owned(),
            effort: self.current_reasoning_effort(),
            service_tier: Some(self.current_service_tier().unwrap_or("default").to_owned()),
            transport: self.config.openrouter_transport,
        }
    }

    pub(crate) fn resolve_draft_model(&mut self, model: DraftModel) {
        if let Some(id) = self.begin_draft_lookup() {
            self.app_event_tx.send(AppEvent::ProviderModel(
                crate::app::ProviderModelEvent::Resolve { id, model },
            ));
        }
    }

    pub(crate) fn begin_draft_lookup(&mut self) -> Option<Uuid> {
        let id = Uuid::new_v4();
        if !self.session_draft.as_mut()?.begin(id.as_u128()) {
            self.add_error_message("Wait for the conversation to start.".into());
            return None;
        }
        self.cancel_pending_speed_shortcut();
        self.dismiss_stale_model_picker();
        self.invalidate_account_state();
        self.account = crate::app_server_session::BootstrapAccount::AwaitingResume;
        self.active_account_label = None;
        self.rate_limit_snapshots_by_limit_id.clear();
        self.provider_turn_rate_limits.clear();
        self.refresh_status_line();
        self.request_redraw();
        Some(id)
    }

    pub(crate) fn draft_lookup(&self, id: Uuid) -> Option<bool> {
        self.session_draft.as_ref()?.lookup(id.as_u128())
    }

    pub(crate) fn install_draft_model(
        &mut self,
        target: &DraftModel,
        listing: crate::model_catalog::ModelListing,
    ) -> Result<(), String> {
        let provider = self
            .config
            .model_providers
            .get(&target.provider)
            .cloned()
            .ok_or_else(|| format!("Provider {} is unavailable.", target.provider))?;
        if self
            .config
            .config_layer_stack
            .required_model_provider()
            .is_some_and(|provider| provider != target.provider)
        {
            return Err("This provider is not allowed by policy.".into());
        }
        self.config.model_provider_id.clone_from(&target.provider);
        self.config.model_provider = provider;
        let catalog = Arc::make_mut(&mut self.model_catalog);
        catalog.clear_models(None);
        catalog.select_provider(target.provider.clone());
        catalog.providers = listing.providers;
        catalog.set_models(listing.models);
        self.config.openrouter_transport = target.transport;
        self.config.model = Some(target.model.clone());
        self.config
            .model_reasoning_effort
            .clone_from(&target.effort);
        self.config.service_tier.clone_from(&target.service_tier);
        self.set_model(&target.model);
        self.set_reasoning_effort(target.effort.clone());
        if self.active_mode_kind() == codex_protocol::config_types::ModeKind::Plan {
            self.set_plan_mode_reasoning_effort(target.effort.clone());
        }
        Ok(())
    }

    pub(crate) fn check_draft_model(
        &self,
        target: &DraftModel,
        strict: bool,
    ) -> Result<(), String> {
        if target.model.is_empty() {
            return Err("No model is selected.".into());
        }
        if strict {
            self.validate_draft_model(target)?;
        }
        Ok(())
    }

    pub(super) fn draft_provider_hint(&self) -> RenderableItem<'static> {
        let text = match self.session_draft {
            Some(SessionDraft::Editing) | None => return RenderableItem::Owned(Box::new(())),
            Some(SessionDraft::Resolving(_)) => vec!["Checking model and account…".dim()],
            Some(SessionDraft::SubmitWhenReady(_)) => vec!["Waiting for model and account…".dim()],
            Some(SessionDraft::Unavailable) => {
                vec!["Choose a model or login with /model or /account.".dim()]
            }
            Some(SessionDraft::Starting) => vec!["Starting conversation…".dim()],
            Some(SessionDraft::AwaitingSignIn(_)) => {
                vec!["/account".into(), " sign in again".dim()]
            }
        };
        RenderableItem::Owned(Box::new(Line::from(text))).inset(Insets::tlbr(
            /*top*/ 0, /*left*/ 2, /*bottom*/ 0, /*right*/ 2,
        ))
    }
}
