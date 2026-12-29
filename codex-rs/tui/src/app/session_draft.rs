//! Delay bare-launch thread creation until the composer has a submitted input.

use super::App;
use super::AppServerSession;
use super::Arc;
use super::ChatWidget;
use super::Config;
use super::FileSearchManager;
use super::ModelCatalog;
use super::ProviderModelChoice;
use super::Result;
use super::ThreadInputState;
use super::startup;
use super::tui;
use crate::chatwidget::DraftModels;
use crate::chatwidget::SessionDraft;
use crate::model_catalog::ModelListing;
use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::DraftModel;
use codex_app_server_protocol::RequestId;
use uuid::Uuid;

async fn read_destination(
    handle: &codex_app_server_client::AppServerRequestHandle,
    params: codex_app_server_protocol::NewThreadAccountParams,
    policy: crate::app_server_session::daybreak_api_key_compat::DraftPolicy,
    refresh: bool,
) -> Result<(codex_app_server_protocol::GetAccountResponse, ModelListing), String> {
    use codex_app_server_protocol as api;
    let provider = params.model_provider.clone();
    let expected = params.account_id.clone();
    let account = handle
        .request_typed::<api::GetAccountResponse>(ClientRequest::GetAccount {
            request_id: RequestId::String(Uuid::new_v4().to_string()),
            params: api::GetAccountParams {
                thread_id: None,
                new_thread: Some(params),
                refresh_token: false,
            },
        })
        .await
        .map_err(|error| error.to_string())?;
    if expected.is_some() && expected != account.account_id {
        return Err("The server did not confirm the selected login.".into());
    }
    let response = handle
        .request_typed::<api::ModelListResponse>(ClientRequest::ModelList {
            request_id: RequestId::String(Uuid::new_v4().to_string()),
            params: api::ModelListParams {
                refresh: refresh.then_some(true),
                model_provider: provider.clone(),
                account_id: account.account_id.clone(),
                include_hidden: Some(true),
                ..Default::default()
            },
        })
        .await
        .map_err(|error| error.to_string())?;
    if response.model_provider != provider {
        return Err("The server did not confirm the selected provider.".into());
    }
    let models = response
        .data
        .into_iter()
        .map(crate::app_server_session::model_preset_from_api_model)
        .collect();
    let models = policy.apply(&account, models).await;
    Ok((
        account,
        ModelListing {
            providers: response.providers,
            models,
        },
    ))
}

pub(super) struct ParkedSessionDraft {
    pub(super) config: Config,
    pub(super) catalog: Arc<ModelCatalog>,
    pub(super) input: ThreadInputState,
    pub(super) context: crate::chatwidget::DraftContext,
}

impl App {
    pub(super) async fn restore_parked_session_draft(
        &mut self,
        tui: &mut tui::Tui,
        server: &mut AppServerSession,
    ) -> Result<bool> {
        if self.agents_overview.parked_draft.is_none() {
            return Ok(false);
        }
        self.enqueue_parked_draft_restore(server).await;
        tui.frame_requester().schedule_frame();
        Ok(true)
    }

    pub(super) async fn commit_parked_session_draft(
        &mut self,
        tui: &mut tui::Tui,
        server: &mut AppServerSession,
    ) -> Result<()> {
        self.reset_for_thread_switch(tui)?;
        self.store_active_thread_receiver().await;
        self.reset_thread_event_state().await;
        let Some(draft) = self.agents_overview.parked_draft.take() else {
            return Ok(());
        };
        self.config = draft.config;
        self.model_catalog = draft.catalog;
        server.set_available_models(self.model_catalog.models().to_vec());
        self.local_settings = self.local_settings.reloaded(&self.config);
        let init =
            self.chatwidget_init_for_forked_or_resumed_thread(tui, self.config.clone(), None);
        self.replace_chat_widget(ChatWidget::new_with_app_event(init));
        self.chat_widget.restore_thread_input_state(
            Some(draft.input),
            crate::chatwidget::ThreadInputStateRestoreMode {
                preserve_in_flight_turn: false,
            },
        );
        self.chat_widget.draft_context = draft.context;
        self.chat_widget.restore_session_draft();
        let mut target = self.chat_widget.draft_model();
        target.service_tier.clone_from(&self.config.service_tier);
        self.load_new_chat(server, Some(target));
        self.file_search =
            FileSearchManager::new(self.config.cwd.to_path_buf(), self.app_event_tx.clone());
        self.refresh_skills(server);
        tui.frame_requester().schedule_frame();
        Ok(())
    }

    pub(super) fn occupies_draft(&self) -> bool {
        self.chat_widget.session_draft.is_some()
            && (self.chat_widget.draft_context.name.is_some()
                || self.chat_widget.has_unsent_input())
    }

    pub(super) async fn enter_new_chat(
        &mut self,
        tui: &mut tui::Tui,
        server: &AppServerSession,
        config: Config,
        settings: crate::local_settings::LocalSettings,
        context: crate::chatwidget::DraftContext,
        target: Option<DraftModel>,
    ) -> Result<()> {
        self.reset_for_thread_switch(tui)?;
        self.store_active_thread_receiver().await;
        self.reset_thread_event_state().await;
        self.local_settings = settings;
        self.config = config;
        self.remember_launch_permissions();
        tui.set_notification_settings(&self.local_settings.tui.notification_settings);
        self.file_search
            .update_search_dir(self.config.cwd.to_path_buf());
        let mut init =
            self.chatwidget_init_for_forked_or_resumed_thread(tui, self.config.clone(), None);
        init.account = crate::app_server_session::BootstrapAccount::AwaitingResume;
        init.model.clone_from(&self.config.model);
        let mut widget = ChatWidget::new_with_app_event(init);
        widget.draft_context = context;
        widget.empty_state_animation.borrow_mut().start_fresh();
        self.replace_chat_widget(widget);
        self.load_new_chat(server, target);
        self.refresh_skills(server);
        self.queue_farm_receipt_replay();
        tui.frame_requester().schedule_frame();
        Ok(())
    }

    pub(super) fn start_draft_session(&mut self, server: &AppServerSession) {
        if self.chat_widget.session_draft != Some(SessionDraft::Starting)
            || self.pending_startup_thread_start
            || self.chat_widget.thread_id().is_some()
        {
            return;
        }
        self.config = self.chat_widget.config_ref().clone();
        self.config.model = Some(self.chat_widget.current_model().to_owned());
        self.config.model_reasoning_effort = self.chat_widget.current_reasoning_effort();
        self.config.service_tier = self.chat_widget.draft_model().service_tier;
        self.pending_startup_thread_start = true;
        let mut launch_choices = crate::app_server_session::StartupLaunchChoices::from_launch(
            &self.cli_kv_overrides,
            &self.harness_overrides,
            &self.loader_overrides,
        );
        if matches!(
            self.runtime_approval_policy_override,
            Some(super::RuntimeApprovalPolicyOverride::Explicit(_))
        ) || self
            .runtime_permission_profile_override
            .as_ref()
            .is_some_and(|p| {
                p.turn_override == super::RuntimePermissionProfileTurnOverride::LegacySandbox
            })
        {
            launch_choices.set_initial_permission_preset(&self.config);
        }
        launch_choices.draft = Some(self.chat_widget.draft_context.clone());
        // Thread start expresses batch as a model selector; settings/update has a transport field.
        launch_choices.model = self.config.model.as_ref().map(|model| {
            if self.chat_widget.openrouter_batch_selected() && !model.ends_with(":batch") {
                format!("{model}:batch")
            } else {
                model.clone()
            }
        });
        launch_choices.effort = self
            .config
            .model_reasoning_effort
            .as_ref()
            .and_then(|effort| serde_json::to_value(effort).ok());
        startup::spawn_startup_thread_start(
            server,
            self.local_settings.clone(),
            self.config.clone(),
            launch_choices,
            self.app_event_tx.clone(),
            Some(self.config.model_provider_id.clone()),
        );
    }

    pub(super) fn browse_draft_models(&mut self, server: &AppServerSession) {
        if self.chat_widget.session_draft.is_none() {
            return;
        }
        let id = Uuid::new_v4();
        self.chat_widget.show_draft_models_loading(id);
        let config = self.chat_widget.config_ref();
        let mut providers = self.model_catalog.providers.clone();
        // A forgotten login can prevent the initial model/list from supplying the menu.
        if providers.is_empty() {
            for (id, info) in &config.model_providers {
                if id == &config.model_provider_id
                    || matches!(
                        id.as_str(),
                        codex_model_provider_info::OPENAI_PROVIDER_ID
                            | codex_model_provider_info::CLAUDE_SUBSCRIPTION_PROVIDER_ID
                            | codex_model_provider_info::OPENROUTER_PROVIDER_ID
                    )
                {
                    providers.push(codex_app_server_protocol::ModelProviderOption {
                        id: id.clone(),
                        name: info.name.clone(),
                    });
                }
            }
        }
        providers.retain(|provider| {
            config
                .config_layer_stack
                .required_model_provider()
                .is_none_or(|id| id == provider.id)
        });
        providers.sort_by_key(|provider| {
            (
                provider.id != config.model_provider_id,
                provider.name.clone(),
            )
        });
        let mut current = (self.chat_widget.session_draft == Some(SessionDraft::Editing)
            && self.model_catalog.provider() == Some(&config.model_provider_id))
        .then(|| self.model_catalog.models().to_vec());
        let rows = providers
            .into_iter()
            .map(|provider| {
                let cached = if provider.id == config.model_provider_id {
                    current.take().map(Ok)
                } else {
                    None
                };
                (provider, cached)
            })
            .collect();
        self.request_draft_models(server, id, rows);
    }

    pub(super) fn refresh_draft_models(
        &mut self,
        server: &AppServerSession,
        id: Uuid,
        rows: DraftModels,
    ) {
        let rows = rows
            .into_iter()
            .map(|(provider, models)| {
                let cached = (!self.chat_widget.live_provider(&provider.id)).then_some(models);
                (provider, cached)
            })
            .collect();
        self.request_draft_models(server, id, rows);
    }

    fn request_draft_models(
        &mut self,
        server: &AppServerSession,
        id: Uuid,
        rows: DraftModels<Option<crate::chatwidget::ProviderRows>>,
    ) {
        use super::turn_submissions::ui_requests::UiRequestKind;
        use super::turn_submissions::ui_requests::UiRequestScope;
        let config = self.chat_widget.config_ref();
        let context = &self.chat_widget.draft_context;
        let policy = server.draft_policy(config, context.remote_cwd.as_deref());
        let requests = rows
            .into_iter()
            .map(|(provider, cached)| {
                let mut params = server.draft_account_params(config, context);
                params.account_id = context.account(&provider.id).map(str::to_owned);
                params.model_provider = Some(provider.id.clone());
                let live = self.chat_widget.live_provider(&provider.id);
                (provider, params, cached, live)
            })
            .collect::<Vec<_>>();
        let cached_live = requests
            .iter()
            .any(|(_, _, cached, live)| *live && cached.is_some());
        self.request_server(
            server,
            UiRequestScope::Connection,
            UiRequestKind::ReadOnly,
            "Loading models",
            move |handle| async move {
                let responses = futures::future::join_all(requests.into_iter().map(
                    |(provider, params, cached, live)| {
                        let handle = &handle;
                        let policy = policy.clone();
                        async move {
                            if let Some(models) = cached {
                                return (provider, models);
                            }
                            let result = tokio::time::timeout(
                                std::time::Duration::from_secs(10),
                                read_destination(handle, params, policy, live),
                            )
                            .await
                            .unwrap_or_else(|_| Err("Timed out.".into()))
                            .map(|(_, listing)| listing.models);
                            (provider, result)
                        }
                    },
                ))
                .await;
                Ok(responses)
            },
            move |app, _, result| {
                app.chat_widget.show_draft_models(
                    id,
                    result.map_err(ToString::to_string),
                    cached_live,
                );
                Ok(())
            },
        );
    }

    pub(super) fn select_draft_provider(
        &mut self,
        server: &AppServerSession,
        choice: ProviderModelChoice,
    ) {
        if let Some(id) = self.chat_widget.begin_draft_lookup() {
            let mut model = DraftModel::from(choice);
            if model.provider == self.chat_widget.config_ref().model_provider_id
                && model.model == self.chat_widget.current_model()
                && model.transport == self.chat_widget.config_ref().openrouter_transport
            {
                model.service_tier = self.chat_widget.draft_model().service_tier;
            }
            self.resolve_draft(server, id, Some(model));
        }
    }

    pub(super) fn load_new_chat(&mut self, server: &AppServerSession, choice: Option<DraftModel>) {
        self.chat_widget
            .edit_session_draft(server.remote_cwd_override());
        if let Some(id) = self.chat_widget.begin_draft_lookup() {
            self.resolve_draft(server, id, choice);
        }
    }

    pub(super) fn resolve_draft(
        &mut self,
        server: &AppServerSession,
        id: Uuid,
        choice: Option<DraftModel>,
    ) {
        use super::turn_submissions::ui_requests::UiRequestKind;
        use super::turn_submissions::ui_requests::UiRequestScope;
        if self.chat_widget.draft_lookup(id).is_none() {
            return;
        }
        self.account_ui.change_destination();
        let config = self.chat_widget.config_ref();
        let explicit = self.harness_overrides.model.is_some()
            || self.harness_overrides.model_provider.is_some()
            || ["model", "model_provider", "model_reasoning_effort"]
                .iter()
                .any(|key| {
                    super::new_session::has_launch_setting(config, &self.cli_kv_overrides, key)
                });
        let explicit_speed = self.harness_overrides.service_tier.is_some()
            || super::new_session::has_launch_setting(
                config,
                &self.cli_kv_overrides,
                "service_tier",
            );
        let configured = DraftModel {
            provider: config.model_provider_id.clone(),
            model: config.model.clone().unwrap_or_default(),
            effort: config.model_reasoning_effort.clone(),
            service_tier: config.service_tier.clone(),
            transport: config.openrouter_transport,
        };
        let required = config
            .config_layer_stack
            .required_model_provider()
            .map(str::to_owned);
        let policy =
            server.draft_policy(config, self.chat_widget.draft_context.remote_cwd.as_deref());
        let unlisted = (!config.model_provider.requires_openai_auth
            && config.model_provider.adapter
                == codex_model_provider_info::ModelProviderAdapter::OpenaiCompatible)
            .then(|| (configured.provider.clone(), configured.model.clone()));
        let preferences = self.chat_widget.draft_context.accounts.clone();
        let mut params = server.draft_account_params(config, &self.chat_widget.draft_context);
        self.request_server(
            server,
            UiRequestScope::Connection,
            UiRequestKind::ReadOnly,
            "Selecting model",
            move |handle| async move {
                let defaults = match preferences {
                    Some(accounts) => codex_app_server_protocol::DraftReadResponse {
                        accounts,
                        model: None,
                    },
                    None => {
                        handle
                            .request_typed(ClientRequest::DraftRead {
                                request_id: RequestId::String(Uuid::new_v4().to_string()),
                                params: codex_app_server_protocol::DraftReadParams::default(),
                            })
                            .await?
                    }
                };
                let saved = defaults.model.filter(|saved| {
                    !explicit && required.as_ref().is_none_or(|p| p == &saved.provider)
                });
                let selected = choice.is_some() || saved.is_some();
                let mut target = choice.unwrap_or_else(|| match saved {
                    Some(mut model) => {
                        model.service_tier = if explicit_speed {
                            configured.service_tier
                        } else {
                            Some(model.service_tier.unwrap_or_else(|| "default".into()))
                        };
                        model
                    }
                    None => configured,
                });
                params.model_provider = Some(target.provider.clone());
                params.account_id = defaults.accounts.get(&target.provider).cloned();
                let result = read_destination(&handle, params, policy, /*refresh*/ false).await;
                if let Ok((_, listing)) = &result
                    && target.model.is_empty()
                    && let Some(model) = listing
                        .models
                        .iter()
                        .find(|model| model.is_default)
                        .or_else(|| listing.models.first())
                {
                    target.model.clone_from(&model.model);
                }
                // A custom endpoint may run a configured model without advertising it.
                let strict = selected
                    && !unlisted.is_some_and(|(provider, model)| {
                        provider == target.provider && model == target.model
                    });
                Ok((target, strict, defaults.accounts, result))
            },
            move |app, server, result| {
                let Some(submit) = app.chat_widget.draft_lookup(id) else {
                    return Ok(());
                };
                let outcome = result
                    .map_err(|error| match error {
                        super::turn_submissions::SubmissionFailure::Rejected(error)
                            if crate::app_server_session::is_method_not_found(error) =>
                        {
                            "New chats require an updated server. Reconnect after it updates."
                                .to_owned()
                        }
                        _ => error.to_string(),
                    })
                    .and_then(|(target, strict, accounts, result)| {
                        app.chat_widget.draft_context.accounts = Some(accounts);
                        let (account, listing) = match result {
                            Ok(response) => response,
                            Err(error) => {
                                // Keep the failed destination visible, so /account repairs that provider.
                                let empty = ModelListing {
                                    providers: app.model_catalog.providers.clone(),
                                    models: Vec::new(),
                                };
                                app.chat_widget.install_draft_model(&target, empty)?;
                                app.config = app.chat_widget.config_ref().clone();
                                return Err(error);
                            }
                        };
                        if let Some(account_id) = account.account_id.as_ref() {
                            app.chat_widget
                                .draft_context
                                .select(&target.provider, account_id.clone());
                        }
                        app.chat_widget.install_draft_model(&target, listing)?;
                        app.config = app.chat_widget.config_ref().clone();
                        app.update_displayed_account(server, None, account);
                        app.model_catalog = app.chat_widget.model_catalog();
                        server.set_available_models(app.model_catalog.models().to_vec());
                        app.chat_widget.check_draft_model(&target, strict)
                    });
                match outcome {
                    Ok(()) => {
                        app.chat_widget.session_draft = Some(SessionDraft::Editing);
                        app.chat_widget.refresh_status_line();
                        if submit {
                            app.chat_widget.request_draft_session();
                        }
                    }
                    Err(error) => {
                        app.chat_widget.fail_draft_lookup(error);
                    }
                }
                app.chat_widget.request_redraw();
                Ok(())
            },
        );
    }
}
