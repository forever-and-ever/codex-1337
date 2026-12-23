//! Accept current account-scoped model replies and refresh present pickers without reopening them.
//! Preserve highlighted models by wire slug, independent of their display names.

use super::model_popups::ALL_MODELS_SELECTION_VIEW_ID;
use super::model_popups::MODEL_LOADING_VIEW_ID;
use super::model_popups::MODEL_OPTIONS_VIEW_ID;
use super::model_popups::MODEL_SELECTION_VIEW_ID;
use super::*;

const PERSISTENT_MODEL_VIEW_ID: &str = "persistent-models";

impl ChatWidget {
    pub(super) fn open_persistent_model_picker(&mut self) {
        let (model_ids, items): (Vec<_>, Vec<_>) = self
            .persistent_models()
            .map(|model| {
                let item = SelectionItem {
                    name: model.display_name.clone(),
                    actions: vec![self.select_session_model_action(
                        model.model.clone(),
                        Some(ReasoningEffortConfig::Persistent),
                    )],
                    dismiss_on_select: true,
                    ..Default::default()
                };
                (model.model.clone(), item)
            })
            .unzip();
        if items.is_empty() {
            if self
                .bottom_pane
                .dismiss_view_by_id(PERSISTENT_MODEL_VIEW_ID)
            {
                self.on_modal_or_popup_closed();
            }
            return;
        }
        self.show_model_selection_view(
            model_ids,
            SelectionViewParams {
                view_id: Some(PERSISTENT_MODEL_VIEW_ID),
                header: self.model_menu_header("Select a Model for Persistent Mode", ""),
                items,
                ..SelectionViewParams::picker()
            },
        );
    }
}

const LOOKUP_VIEW: &str = "model-lookup";

pub(super) enum ModelLookup {
    Effort,
    Select(super::model_command::ModelCommandArgs),
}

pub(crate) enum LivePicker {
    Session,
    Provider(codex_app_server_protocol::ModelProviderOption),
    Draft(super::provider_models::DraftModels),
}

pub(super) enum ModelPopupRequest {
    Refresh(uuid::Uuid),
    Poll(uuid::Uuid, LivePicker),
    Lookup {
        action: ModelLookup,
        id: uuid::Uuid,
        provider: String,
        thread: Option<ThreadId>,
        model: String,
    },
}

impl ModelPopupRequest {
    pub(super) fn id(&self) -> uuid::Uuid {
        match self {
            Self::Refresh(id) | Self::Poll(id, _) | Self::Lookup { id, .. } => *id,
        }
    }
}

impl ChatWidget {
    pub(super) fn request_model_lookup(&mut self, action: ModelLookup) {
        let (title, progress) = match &action {
            ModelLookup::Effort => ("Reasoning effort", "Loading reasoning choices…"),
            ModelLookup::Select(_) => ("Model", "Checking available models…"),
        };
        let request_id = uuid::Uuid::new_v4();
        self.model_popup_request = Some(ModelPopupRequest::Lookup {
            action,
            id: request_id,
            provider: self.config.model_provider_id.clone(),
            thread: self.thread_id,
            model: self.current_model().to_string(),
        });
        self.bottom_pane.show_selection_view(SelectionViewParams {
            view_id: Some(LOOKUP_VIEW),
            title: Some(title.into()),
            items: vec![SelectionItem {
                name: progress.into(),
                is_disabled: true,
                ..Default::default()
            }],
            on_cancel: Some(Box::new(move |tx| {
                tx.send(AppEvent::CancelModelRequest { request_id });
            })),
            ..SelectionViewParams::picker()
        });
        self.app_event_tx.send(AppEvent::FetchModels { request_id });
    }

    pub(crate) fn live_provider(&self, id: &str) -> bool {
        id == codex_model_provider_info::CLAUDE_SUBSCRIPTION_PROVIDER_ID
            || self
                .config
                .model_providers
                .get(id)
                .is_some_and(|provider| provider.adapter.speaks_anthropic_messages())
    }

    pub(crate) fn wants_live_catalog(&self) -> bool {
        self.live_provider(&self.config.model_provider_id)
            && (matches!(
                self.bottom_pane.active_view_id(),
                Some(
                    MODEL_SELECTION_VIEW_ID | ALL_MODELS_SELECTION_VIEW_ID | MODEL_LOADING_VIEW_ID
                )
            ) || matches!(
                &self.model_popup_request,
                Some(ModelPopupRequest::Lookup {
                    action: ModelLookup::Select(_),
                    ..
                })
            ))
    }

    /// One timer per reply, never an interval. Neither a slow request nor a dismissed
    /// picker can accumulate background work. Only the receipt crosses the timer.
    pub(super) fn watch_picker(&mut self, picker: LivePicker, immediate: bool) {
        let id = uuid::Uuid::new_v4();
        self.model_popup_request = Some(ModelPopupRequest::Poll(id, picker));
        let tx = self.app_event_tx.clone();
        let event = AppEvent::ProviderModel(crate::app::ProviderModelEvent::Poll(id));
        if immediate {
            tx.send(event);
        } else {
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                tx.send(event);
            });
        }
    }

    pub(crate) fn take_picker_poll(&mut self, id: uuid::Uuid) -> Option<LivePicker> {
        let Some(ModelPopupRequest::Poll(_, picker)) = self
            .model_popup_request
            .take_if(|request| matches!(request, ModelPopupRequest::Poll(key, _) if *key == id))
        else {
            return None;
        };
        let visible = match &picker {
            LivePicker::Session => self.wants_live_catalog(),
            LivePicker::Draft(_) | LivePicker::Provider(_) => {
                self.bottom_pane.active_view_id()
                    == Some(super::provider_models::PROVIDER_MODELS_VIEW)
            }
        };
        if !visible || self.model_picker_unavailable().is_some() {
            return None;
        }
        self.set_model_refresh_request(id);
        Some(picker)
    }

    pub(crate) fn model_picker_unavailable(&self) -> Option<String> {
        match self.model_catalog.provider_write.try_lock() {
            Ok(changed) => changed.then(|| "The model list may be out of date. Restart the app server and TUI to refresh /model.".into()),
            Err(_) => Some("Saving the default provider. Try /model after the save finishes.".into()),
        }
    }

    pub(super) fn scope_model_picker_event(&self) -> impl Fn(AppEvent) -> AppEvent + use<> {
        let backend = self.model_catalog.backend;
        let thread_id = self.thread_id;
        move |event| match backend {
            Some(backend) => AppEvent::ScopedModelPicker {
                backend,
                thread_id,
                event: Box::new(event),
            },
            None => event,
        }
    }

    pub(crate) fn dismiss_stale_model_picker(&mut self) {
        self.model_popup_request = None;
        let had_popup = !self.no_modal_or_popup_active();
        for id in [
            super::provider_models::PROVIDER_MODELS_VIEW,
            LOOKUP_VIEW,
            MODEL_LOADING_VIEW_ID,
            PERSISTENT_MODEL_VIEW_ID,
            MODEL_OPTIONS_VIEW_ID,
            ALL_MODELS_SELECTION_VIEW_ID,
            MODEL_SELECTION_VIEW_ID,
        ] {
            while self.bottom_pane.dismiss_view_by_id(id) {}
        }
        if had_popup && self.no_modal_or_popup_active() {
            self.app_event_tx.send(AppEvent::SettingsSelectionClosed);
        }
    }

    pub(super) fn set_model_refresh_request(&mut self, request_id: uuid::Uuid) {
        self.bottom_pane.dismiss_view_by_id(LOOKUP_VIEW);
        self.model_popup_request = Some(ModelPopupRequest::Refresh(request_id));
    }

    // A resumed API-key or command-backed chat cannot use another thread's
    // access metadata. Hold its first prompt for the matching policy check.
    pub(super) fn awaiting_model_access(&self) -> bool {
        self.daybreak_enabled
            && self.daybreak_uses_api_key_auth()
            && self.daybreak_account_eligible()
            && matches!(
                self.model_popup_request,
                Some(ModelPopupRequest::Refresh(_) | ModelPopupRequest::Lookup { .. })
            )
    }

    fn resume_pending_submission(&mut self) {
        if self.pending_safety_rewrite.is_none() {
            self.submit_initial_user_message_if_pending();
            self.maybe_send_next_queued_input();
        }
    }
    pub(crate) fn cancel_model_request(&mut self, request_id: uuid::Uuid) {
        if self
            .model_popup_request
            .as_ref()
            .is_some_and(|request| request.id() == request_id)
        {
            let held = self.awaiting_model_access();
            self.model_popup_request = None;
            self.bottom_pane.dismiss_view_by_id(LOOKUP_VIEW);
            if held {
                self.resume_pending_submission();
            }
        }
    }

    pub(super) fn set_model_provider(&mut self, provider: &str) {
        if self.config.model_provider_id != provider {
            self.provider_turn_rate_limits.clear();
            self.config.model_provider_id = provider.to_owned();
            if let Some(info) = self.config.model_providers.get(provider) {
                self.config.model_provider = info.clone();
            }
        }
        if self
            .model_catalog
            .provider()
            .is_some_and(|current| current != provider)
        {
            self.dismiss_stale_model_picker();
            Arc::make_mut(&mut self.model_catalog).select_provider(provider.to_owned());
            if self.model_catalog.models().is_empty() || self.daybreak_uses_api_key_auth() {
                self.refresh_account_scoped_models();
            } else {
                self.app_event_tx.send(AppEvent::SyncModelCatalog);
            }
        }
        self.realtime_conversation_available_for_thread = self.realtime_supported_by_provider()
            && self.config.features.enabled(Feature::RealtimeConversation)
            && codex_realtime_webrtc::RealtimeWebrtcSession::is_supported();
        self.bottom_pane
            .set_voice_command_enabled(self.realtime_conversation_available_for_thread);
    }

    pub(crate) fn clear_account_models(&mut self, except_provider: Option<&str>) {
        Arc::make_mut(&mut self.model_catalog).clear_models(except_provider);
        self.sync_model_commands();
    }

    pub(super) fn refresh_account_scoped_models(&mut self) {
        if self.loaded_account().is_none() && !self.daybreak_uses_api_key_auth() {
            return;
        }
        if self.model_catalog.provider_may_have_changed() {
            return;
        }
        // Identity, not account kind, determines whether cached access programs are authoritative.
        for model in Arc::make_mut(&mut self.model_catalog).models_mut() {
            model.available_access_programs = None;
        }
        let request_id = uuid::Uuid::new_v4();
        self.set_model_refresh_request(request_id);
        self.app_event_tx.send(AppEvent::FetchModels { request_id });
    }

    fn model_popup_view_id(&self) -> Option<&'static str> {
        [
            MODEL_SELECTION_VIEW_ID,
            ALL_MODELS_SELECTION_VIEW_ID,
            PERSISTENT_MODEL_VIEW_ID,
        ]
        .into_iter()
        .find(|view_id| {
            self.bottom_pane
                .selected_index_for_present_view(view_id)
                .is_some()
        })
    }

    pub(crate) fn model_popup_request_is_current(&self, request_id: uuid::Uuid) -> bool {
        match self.model_popup_request.as_ref() {
            Some(ModelPopupRequest::Refresh(id)) => *id == request_id,
            Some(ModelPopupRequest::Lookup {
                id,
                provider,
                thread,
                model,
                ..
            }) => {
                *id == request_id
                    && *provider == self.config.model_provider_id
                    && *thread == self.thread_id
                    && model == self.current_model()
                    && self.bottom_pane.active_view_id() == Some(LOOKUP_VIEW)
            }
            Some(ModelPopupRequest::Poll(..)) | None => false,
        }
    }

    pub(crate) fn on_models_loaded(
        &mut self,
        request_id: uuid::Uuid,
        result: Result<crate::model_catalog::ModelListing, String>,
    ) -> bool {
        if self.model_catalog.provider_may_have_changed()
            || !self.model_popup_request_is_current(request_id)
        {
            self.cancel_model_request(request_id);
            return false;
        }
        let held = self.awaiting_model_access();
        let changed = self.apply_model_listing(result);
        if held {
            self.resume_pending_submission();
        }
        changed
    }

    fn apply_model_listing(
        &mut self,
        result: Result<crate::model_catalog::ModelListing, String>,
    ) -> bool {
        let lookup = match self.model_popup_request.take() {
            Some(ModelPopupRequest::Lookup { action, .. }) => {
                self.bottom_pane.dismiss_view_by_id(LOOKUP_VIEW);
                Some(action)
            }
            Some(ModelPopupRequest::Refresh(_)) => None,
            Some(ModelPopupRequest::Poll(..)) | None => {
                unreachable!("a current model request must be pending")
            }
        };
        let loading = self.bottom_pane.active_view_id() == Some(MODEL_LOADING_VIEW_ID);
        self.bottom_pane.dismiss_view_by_id(MODEL_LOADING_VIEW_ID);
        let listing = match result {
            Ok(listing) => listing,
            Err(error) => {
                if loading {
                    self.add_error_message("Could not load models. Try /model again.".into());
                }
                if self.wants_live_catalog() {
                    self.watch_picker(LivePicker::Session, /*immediate*/ false);
                }
                if lookup.is_some() {
                    self.add_error_message(format!("Cannot load model choices: {error}"));
                }
                return false;
            }
        };
        let effort_preset = if matches!(lookup, Some(ModelLookup::Effort)) {
            listing
                .models
                .iter()
                .find(|preset| preset.model == self.current_model())
                .cloned()
        } else {
            None
        };
        let replace_models = !listing.models.is_empty() || self.model_catalog.retained_for_routing;
        let changed = !((!replace_models || self.model_catalog.models() == listing.models)
            && self.model_catalog.providers == listing.providers);
        if changed {
            let catalog = Arc::make_mut(&mut self.model_catalog);
            if replace_models {
                catalog.set_models(listing.models);
            }
            catalog.providers = listing.providers;
            self.set_daybreak_enabled(self.daybreak_enabled);
            self.refresh_effective_service_tier();
            self.refresh_model_dependent_surfaces();
        }
        match lookup {
            Some(ModelLookup::Effort) => {
                if let Some(preset) = effort_preset {
                    self.open_reasoning_popup(preset);
                } else {
                    self.add_error_message(format!(
                        "No reasoning choices were returned for {}.",
                        self.current_model()
                    ));
                }
            }
            Some(ModelLookup::Select(args)) => self.apply_model_command(&args),
            None => {}
        }
        if loading {
            self.open_model_popup_with_presets(self.model_catalog.models().to_vec());
            if self.no_modal_or_popup_active() {
                self.on_modal_or_popup_closed();
            }
        }
        if self.wants_live_catalog() {
            self.watch_picker(LivePicker::Session, /*immediate*/ false);
        }
        changed
    }

    /// Keep a present model picker aligned with the active task, including Reserve entry/exit.
    pub(super) fn refresh_open_model_picker(&mut self) {
        // Refresh an existing parent without reopening it or interrupting its reasoning child.
        match self.model_popup_view_id() {
            Some(MODEL_SELECTION_VIEW_ID) => self.open_model_popup_with_presets(
                self.model_catalog.try_list_models().unwrap_or_default(),
            ),
            Some(PERSISTENT_MODEL_VIEW_ID) => self.open_persistent_model_picker(),
            Some(ALL_MODELS_SELECTION_VIEW_ID) => self.open_all_models_popup(),
            _ => {}
        }
    }

    pub(super) fn show_model_selection_view(
        &mut self,
        model_ids: Vec<String>,
        mut params: SelectionViewParams,
    ) {
        let selected_index = params
            .view_id
            .and_then(|view_id| self.bottom_pane.selected_index_for_present_view(view_id));
        let selected_model = selected_index.and_then(|index| self.model_popup_model_ids.get(index));
        params.initial_selected_idx = model_ids
            .iter()
            .position(|model| Some(model) == selected_model)
            .or(params.initial_selected_idx);
        self.model_popup_model_ids = model_ids;
        if let Some(view_id) = params
            .view_id
            .filter(|id| selected_index.is_some() || self.bottom_pane.active_view_id() == Some(*id))
        {
            if params.is_searchable {
                params.initial_search_query = self.bottom_pane.picker_query(view_id);
            }
            self.bottom_pane
                .replace_selection_view_if_present(view_id, params);
        } else {
            self.bottom_pane.show_selection_view(params);
        }
    }
}
