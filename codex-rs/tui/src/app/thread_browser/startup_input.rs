//! Hand startup input to the session selected in the shared thread browser.

use super::HistoryAction;
use crate::app::AGENTS_OVERVIEW_VIEW_ID;
use crate::app::App;
use crate::app::AppRunControl;
use crate::app::agents_overview_backends::AgentsOverviewThread;
use crate::app::new_session::has_launch_setting;
use crate::app::startup::prepare_fresh_startup_config;
use crate::app::startup::startup_model;
use crate::app::startup_bootstrap::bootstrap_server_owned_start;
use crate::app::startup_bootstrap::uses_server_owned_fresh_bootstrap;
use crate::app::startup_prompts::handle_model_migration_prompt_if_needed;
use crate::app_event::AppEvent;
use crate::app_server_session::AppServerBootstrap;
use crate::app_server_session::AppServerSession;
use crate::app_server_session::StartupLaunchChoices;
use crate::chatwidget::ChatWidget;
use crate::chatwidget::UserMessage;
use crate::chatwidget::create_initial_user_message;
use crate::history_cell::StartupWarningsCell;
use crate::legacy_core::config::Config;
use crate::model_catalog::ModelCatalog;
use crate::onboarding::DirectoryTrustOptions;
use crate::onboarding::onboarding_screen::check_directory_trust;
use crate::resume_picker::SessionSelection;
use crate::resume_picker::SessionTarget;
use crate::startup_hooks_review::StartupHooksReviewOutcome;
use crate::startup_hooks_review::load_startup_hooks_review_entry;
use crate::startup_hooks_review::maybe_run_startup_hooks_review;
use crate::tui::Tui;
use codex_protocol::ThreadId;
use color_eyre::Result;
use std::path::PathBuf;
use std::sync::Arc;

pub(in crate::app) struct StartupHistoryInput {
    initial_user_message: Option<UserMessage>,
    launch_warning: Option<String>,
    destination: StartupDestination,
    pub(in crate::app) resume_preset: Option<crate::resume_permissions::DeferredResumePreset>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum StartupDestination {
    Saved,
    Observer(AgentsOverviewThread),
    Fresh,
}

impl StartupHistoryInput {
    pub(in crate::app) fn new(
        prompt: Option<String>,
        images: Vec<PathBuf>,
        launch_warning: Option<String>,
        resume_preset: Option<crate::resume_permissions::DeferredResumePreset>,
    ) -> Self {
        Self {
            initial_user_message: create_initial_user_message(prompt, images, Vec::new()),
            launch_warning,
            destination: StartupDestination::Saved,
            resume_preset,
        }
    }
}

impl App {
    pub(in crate::app) fn activate_browser_history(
        &mut self,
        tui: &Tui,
        server: &AppServerSession,
        key: AgentsOverviewThread,
        action: HistoryAction,
    ) {
        if !self.can_select_thread() {
            return;
        }
        if action == HistoryAction::Resume
            && (key.backend != server.backend_id() || server.uses_remote_workspace())
            && self
                .startup_history_input
                .as_ref()
                .is_some_and(|input| input.resume_preset.is_some())
        {
            self.add_agents_overview_error(
                "Permission overrides are not supported when resuming a remote task.".into(),
            );
            return;
        }
        if key.backend == server.backend_id() {
            if action == HistoryAction::Resume
                && self.ignore_same_thread_resume(&SessionTarget {
                    backend_id: key.backend,
                    path: None,
                    thread_id: key.thread_id,
                    cwd: None,
                    history_mode: None,
                })
            {
                self.supersede_pending_navigation();
                self.agents_overview.hidden_threads.remove(&key.thread_id);
                self.finish_history_browser_view();
                tui.frame_requester().schedule_frame();
                return;
            }
            if let Some(input) = self.startup_history_input.as_mut() {
                input.destination = StartupDestination::Saved;
            }
            self.enqueue_saved_thread_navigation(server, key.thread_id, action);
        } else if action == HistoryAction::Resume && self.ssh_backends.target(key.backend).is_some()
        {
            if let Some(input) = self.startup_history_input.as_mut() {
                input.destination = StartupDestination::Observer(key);
            }
            self.request_backend_thread(key.backend, key.thread_id);
        } else {
            self.add_agents_overview_error(
                "This conversation belongs to another backend. Open it using that backend.".into(),
            );
        }
    }

    fn finish_history_browser_view(&mut self) {
        if self
            .chat_widget
            .selected_index_for_present_view(AGENTS_OVERVIEW_VIEW_ID)
            .is_some()
        {
            if let Ok(mut state) = self.agents_overview.view_state.lock() {
                state.completion = Some(crate::bottom_pane::ViewCompletion::Accepted);
            }
            self.chat_widget.pre_draw_tick();
        }
    }

    pub(in crate::app) fn startup_history_has_prompt(&self) -> bool {
        self.startup_history_input
            .as_ref()
            .is_some_and(|input| input.initial_user_message.is_some())
    }

    pub(in crate::app) fn deliver_startup_history_input(&mut self, read_only: bool) {
        let Some(input) = self.startup_history_input.take() else {
            return;
        };
        // The pre-attachment transcript is replaced by replay. Launch diagnostics belong
        // to the TUI rather than that provisional transcript.
        if let Some(warning) = input.launch_warning {
            self.app_event_tx.send(AppEvent::InsertHistoryCell(Box::new(
                StartupWarningsCell::new(vec![warning]),
            )));
        }
        if let Some(message) = input.initial_user_message {
            if read_only {
                self.chat_widget.restore_user_message_to_composer(message);
            } else {
                // The configured/replay events consume the positional prompt, not the browser.
                self.chat_widget.initial_user_message = Some(message);
                self.chat_widget.submit_initial_user_message_if_pending();
            }
        }
    }

    pub(in crate::app) fn deliver_startup_observer_input(
        &mut self,
        server: &AppServerSession,
        thread_id: ThreadId,
        read_only: bool,
    ) {
        let key = AgentsOverviewThread {
            backend: server.backend_id(),
            thread_id,
        };
        if self
            .startup_history_input
            .as_ref()
            .is_some_and(|input| input.destination == StartupDestination::Observer(key))
        {
            self.deliver_startup_history_input(read_only);
        }
    }

    pub(in crate::app) fn deliver_startup_fresh_input(&mut self) {
        if self
            .startup_history_input
            .as_ref()
            .is_some_and(|input| input.destination == StartupDestination::Fresh)
        {
            self.deliver_startup_history_input(false);
        }
    }

    pub(in crate::app) fn recover_unbound_startup_history_input(&mut self) -> bool {
        if self.startup_history_input.is_some()
            && self
                .primary_session_configured
                .as_ref()
                .is_some_and(|configured| {
                    self.chat_widget.thread_id() == Some(configured.thread_id)
                })
        {
            // An alternate open (for example via Live) did not confirm sending the launch input.
            self.deliver_startup_history_input(true);
            return true;
        }
        false
    }

    pub(in crate::app) fn install_startup_history_catalog(
        &mut self,
        server: &mut AppServerSession,
        bootstrap: &AppServerBootstrap,
    ) {
        server.install_bootstrap_catalog(bootstrap);
        self.model_catalog = Arc::new(
            ModelCatalog::new(
                bootstrap.available_models.clone(),
                bootstrap.catalog_provider.clone(),
            )
            .for_backend(server.backend_id(), &mut self.provider_writes)
            .with_collaboration_modes(bootstrap.collaboration_modes.clone()),
        );
    }

    pub(in crate::app) async fn cancel_history_browser(
        &mut self,
        tui: &mut Tui,
        server: &mut AppServerSession,
    ) -> Result<AppRunControl> {
        let Some(input) = self.startup_history_input.as_ref() else {
            self.finish_history_browser_view();
            if self.server_operations.preview(None).navigation.is_none() {
                self.chat_widget.maybe_send_next_queued_input();
            }
            tui.frame_requester().schedule_frame();
            return Ok(AppRunControl::Continue);
        };

        if self.server_operations.preview(None).navigation.is_some() {
            return Ok(AppRunControl::Continue);
        }

        let draft = input.initial_user_message.is_none()
            && self.harness_overrides.model.is_none()
            && self.harness_overrides.model_provider.is_none()
            && !has_launch_setting(&self.config, &self.cli_kv_overrides, "model")
            && !has_launch_setting(&self.config, &self.cli_kv_overrides, "model_provider");
        let (review, defaults) = match Box::pin(self.prepare_history_fresh_start(tui, server)).await
        {
            Ok(Some(result)) => result,
            Ok(None) => return Ok(AppRunControl::Continue),
            Err(error) => {
                self.add_agents_overview_error(format!("Failed to prepare new session: {error:#}"));
                return Ok(AppRunControl::Continue);
            }
        };
        if let StartupHooksReviewOutcome::OpenHooksBrowser(hooks) = review {
            self.chat_widget.open_hooks_browser(hooks);
            return Ok(AppRunControl::Continue);
        }
        let mut config = self.config.clone();
        let mut launch_choices = StartupLaunchChoices::from_launch(
            &self.cli_kv_overrides,
            &self.harness_overrides,
            &self.loader_overrides,
        );
        let bootstrap = if uses_server_owned_fresh_bootstrap(
            &SessionSelection::StartFresh,
            &self.loader_overrides,
        ) {
            bootstrap_server_owned_start(
                server,
                &mut config,
                &mut launch_choices,
                &self.cli_kv_overrides,
                &self.harness_overrides,
            )
            .await
        } else {
            server.bootstrap(&config).await
        };
        let (bootstrap, model) = match bootstrap.and_then(|bootstrap| {
            let model = startup_model(&config, &bootstrap, true)?;
            Ok((bootstrap, model))
        }) {
            Ok(result) => result,
            Err(error) => {
                self.add_agents_overview_error(format!("Failed to prepare new session: {error:#}"));
                return Ok(AppRunControl::Continue);
            }
        };
        launch_choices.apply_projectless_approval_policy(
            defaults.approval_policy,
            bootstrap.allowed_approval_policies.as_deref(),
        );
        if let Some(exit) = handle_model_migration_prompt_if_needed(
            tui,
            &mut config,
            &self.local_settings,
            &mut launch_choices,
            Some(&model),
            &self.app_event_tx,
            &bootstrap.available_models,
        )
        .await?
        {
            return Ok(AppRunControl::Exit(exit.exit_reason));
        }
        self.install_startup_history_catalog(server, &bootstrap);

        let mut init = self.chatwidget_init_for_forked_or_resumed_thread(tui, config.clone(), None);
        init.account = bootstrap.account;
        init.model = config.model.clone().or(Some(model));
        self.config = config;
        let mut widget = ChatWidget::new_with_app_event(init);
        if draft {
            widget.restore_session_draft();
        } else {
            widget.set_queue_submissions_until_session_configured(true);
        }
        widget.empty_state_animation.borrow_mut().start_fresh();
        self.replace_chat_widget(widget);
        if draft {
            self.deliver_startup_history_input(false);
        } else {
            if let Some(input) = self.startup_history_input.as_mut() {
                input.destination = StartupDestination::Fresh;
            }
            self.pending_startup_thread_start = true;
            crate::app::startup::spawn_startup_thread_start(
                server,
                self.local_settings.clone(),
                self.config.clone(),
                launch_choices,
                self.app_event_tx.clone(),
                server.explicit_model_provider(&self.config),
            );
        }
        tui.frame_requester().schedule_frame();
        Ok(AppRunControl::Continue)
    }

    async fn prepare_history_fresh_start(
        &mut self,
        tui: &mut Tui,
        server: &mut AppServerSession,
    ) -> Result<
        Option<(
            StartupHooksReviewOutcome,
            crate::projectless::AppliedDefaults,
        )>,
    > {
        let mut config = self
            .capture_config_rebuild(self.launch_cwd.clone(), None)
            .run()
            .await?
            .0;
        if !server.uses_remote_workspace() || server.remote_cwd_override().is_some() {
            let cwd = server.remote_cwd_override().unwrap_or(config.cwd.as_path());
            let consent = Box::pin(check_directory_trust(
                tui,
                server,
                &config,
                &self.app_server_target,
                cwd,
                DirectoryTrustOptions::default(),
                None,
            ))
            .await?;
            if consent.should_exit {
                return Ok(None);
            }
            if consent.directory_trust_persisted && !server.uses_remote_workspace() {
                config = self
                    .capture_config_rebuild(self.launch_cwd.clone(), None)
                    .run()
                    .await?
                    .0;
            }
        }
        Self::authenticate_history_start(tui, server, &config, &SessionSelection::StartFresh)
            .await?;
        let defaults = prepare_fresh_startup_config(
            &mut config,
            server,
            &self.app_server_target,
            &self.cli_kv_overrides,
            &self.harness_overrides,
            &self.environment_manager,
        )
        .await?;
        let entry =
            load_startup_hooks_review_entry(server.request_handle(), config.cwd.to_path_buf())
                .await;
        let hooks =
            maybe_run_startup_hooks_review(server, tui, &config, config.bypass_hook_trust, entry)
                .await?;
        self.install_refreshed_config(config)?;
        Ok(Some((hooks, defaults)))
    }
    pub(in crate::app) async fn authenticate_history_start(
        tui: &mut Tui,
        server: &mut AppServerSession,
        config: &Config,
        selection: &SessionSelection,
    ) -> Result<()> {
        if !server.uses_remote_workspace()
            && let Some(prompt) = crate::device_login::start_if_needed(
                server,
                selection,
                config,
                crate::device_login::prefer_device_login(),
            )
            .await?
        {
            crate::onboarding::onboarding_screen::run_gateway_device_login(tui, server, prompt)
                .await?;
        }
        Ok(())
    }
}
