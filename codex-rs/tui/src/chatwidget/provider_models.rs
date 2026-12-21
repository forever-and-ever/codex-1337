//! Choose across providers before the first send. Attached chats open a fresh draft.

use super::AppEvent;
use super::ChatWidget;
use super::LivePicker;
use super::ModelPreset;
use super::SelectionItem;
use super::SelectionViewParams;
use crate::app::ProviderModelChoice;
use crate::app::ProviderModelEvent;
use crate::bottom_pane::SearchMode;
use crate::model_catalog::ModelListing;

use codex_app_server_protocol::ModelProviderOption;
use codex_protocol::openai_models::ReasoningEffort;

pub(crate) type ProviderRows = Result<Vec<ModelPreset>, String>;
pub(crate) type DraftModels<T = ProviderRows> = Vec<(ModelProviderOption, T)>;

pub(super) const PROVIDER_MODELS_VIEW: &str = "provider-models";

pub(super) fn reasoning_choices(model: &ModelPreset) -> Vec<ReasoningEffort> {
    let mut efforts: Vec<_> = model
        .supported_reasoning_efforts
        .iter()
        .map(|preset| preset.effort.clone())
        .collect();
    if efforts.is_empty() {
        efforts.push(model.default_reasoning_effort.clone());
    }
    // Preserve the provider's order below Max. Ultra requires explicit selection.
    efforts.sort_by_key(|effort| match effort {
        ReasoningEffort::Max => 1,
        ReasoningEffort::Persistent => 2,
        ReasoningEffort::Ultra => 3,
        _ => 0,
    });
    efforts
}

impl ChatWidget {
    pub(super) fn prepend_provider_choices(
        &self,
        items: &mut Vec<SelectionItem>,
        model_ids: &mut Vec<String>,
    ) {
        for (index, (provider, choice)) in self.provider_choices().enumerate() {
            model_ids.insert(index, format!("provider:{}", provider.id));
            items.insert(index, choice);
        }
    }

    pub(super) fn provider_choices(
        &self,
    ) -> impl Iterator<Item = (&ModelProviderOption, SelectionItem)> {
        self.model_catalog
            .providers
            .iter()
            .filter(move |provider| provider.id != self.config.model_provider_id)
            .map(|provider| {
                let action_provider = provider.clone();
                (
                    provider,
                    SelectionItem {
                        name: format!("{}…", provider.name),
                        description: Some("Choose a model for a new conversation.".into()),
                        actions: vec![Box::new(move |tx| {
                            tx.send(AppEvent::ProviderModel(ProviderModelEvent::Open(
                                action_provider.clone(),
                            )));
                        })],
                        dismiss_on_select: true,
                        ..Default::default()
                    },
                )
            })
    }

    pub(crate) fn show_draft_models_loading(&mut self, request_id: uuid::Uuid) {
        self.set_model_refresh_request(request_id);
        self.model_popup_model_ids.clear();
        self.bottom_pane.show_selection_view(SelectionViewParams {
            view_id: Some(PROVIDER_MODELS_VIEW),
            title: Some("Loading models…".into()),
            is_searchable: true,
            search_mode: SearchMode::ImmediateWithSlash,
            ..SelectionViewParams::picker()
        });
    }

    pub(crate) fn show_draft_models(
        &mut self,
        request_id: uuid::Uuid,
        result: Result<DraftModels, String>,
        cached_live: bool,
    ) {
        if !self.model_popup_request_is_current(request_id)
            || self.bottom_pane.active_view_id() != Some(PROVIDER_MODELS_VIEW)
        {
            return;
        }
        self.model_popup_request = None;
        let providers = match result {
            Ok(providers) => providers,
            Err(error) => {
                self.bottom_pane.dismiss_view_by_id(PROVIDER_MODELS_VIEW);
                self.add_error_message(error);
                return;
            }
        };
        let mut items = Vec::new();
        let mut ids = Vec::new();
        for (provider, models) in &providers {
            match models {
                Ok(models) => {
                    for model in models.iter().filter(|model| model.show_in_picker) {
                        let id = format!("{}/{}", provider.id, model.model);
                        let provider = provider.clone();
                        let model = model.clone();
                        let current = if self.openrouter_batch_selected() {
                            model.model.strip_suffix(":batch") == Some(self.current_model())
                        } else {
                            model.model == self.current_model()
                        };
                        items.push(SelectionItem {
                            name: format!("{} · {}", provider.name, model.display_name),
                            description: Some(model.description.clone()),
                            is_current: current && provider.id == self.config.model_provider_id,
                            search_value: Some(format!(
                                "{} {} {}\n{id}\n{}",
                                provider.name, model.display_name, model.model, model.description
                            )),
                            actions: vec![Box::new(move |tx| {
                                tx.send(AppEvent::OpenProviderReasoning {
                                    provider: provider.clone(),
                                    model: model.clone(),
                                });
                            })],
                            dismiss_on_select: true,
                            ..Default::default()
                        });
                        ids.push(id);
                    }
                }
                Err(error) => {
                    ids.push(format!("error:{}", provider.id));
                    items.push(SelectionItem {
                        name: provider.name.clone(),
                        disabled_reason: Some(error.clone()),
                        is_disabled: true,
                        ..Default::default()
                    });
                }
            }
            if provider.id == codex_model_provider_info::OPENROUTER_PROVIDER_ID {
                let provider = provider.clone();
                ids.push(format!("provider:{}", provider.id));
                let name = "Browse OpenRouter…";
                items.push(SelectionItem {
                    name: name.into(),
                    search_value: Some(name.into()),
                    actions: vec![Box::new(move |tx| {
                        tx.send(AppEvent::ProviderModel(ProviderModelEvent::Open(
                            provider.clone(),
                        )));
                    })],
                    dismiss_on_select: true,
                    ..Default::default()
                });
            }
        }
        self.show_model_selection_view(
            ids,
            SelectionViewParams {
                view_id: Some(PROVIDER_MODELS_VIEW),
                title: Some("Model".into()),
                initial_selected_idx: items.iter().position(|item| item.is_current),
                is_searchable: true,
                items,
                search_mode: SearchMode::ImmediateWithSlash,
                ..SelectionViewParams::picker()
            },
        );
        if providers
            .iter()
            .any(|(provider, _)| self.live_provider(&provider.id))
        {
            self.watch_picker(LivePicker::Draft(providers), cached_live);
        }
    }

    pub(crate) fn show_provider_models_loading(
        &mut self,
        request_id: uuid::Uuid,
        provider: &ModelProviderOption,
    ) {
        if self.refuse_pending_account_operation() {
            return;
        }
        self.set_model_refresh_request(request_id);
        self.model_popup_model_ids.clear();
        self.bottom_pane.show_selection_view(SelectionViewParams {
            view_id: Some(PROVIDER_MODELS_VIEW),
            title: Some(format!("New {} conversation", provider.name)),
            items: vec![SelectionItem {
                name: "Loading models…".into(),
                is_disabled: true,
                ..Default::default()
            }],
            ..SelectionViewParams::picker()
        });
    }

    pub(crate) fn show_provider_models(
        &mut self,
        request_id: uuid::Uuid,
        provider: &ModelProviderOption,
        result: Result<ModelListing, String>,
    ) {
        if !self.model_popup_request_is_current(request_id)
            || self.bottom_pane.active_view_id() != Some(PROVIDER_MODELS_VIEW)
        {
            return;
        }
        self.model_popup_request = None;
        if self.live_provider(&provider.id) {
            self.watch_picker(
                LivePicker::Provider(provider.clone()),
                /*immediate*/ false,
            );
        }
        // Escape or navigation during discovery must not reopen a dismissed picker.
        let (models, error) = match result {
            Ok(listing) if !listing.models.is_empty() => (listing.models, None),
            Ok(_) => (
                Vec::new(),
                Some("No models are available for this provider.".to_string()),
            ),
            Err(error) => (Vec::new(), Some(error)),
        };
        let mut items = Vec::new();
        let ids = models.iter().map(|model| model.model.clone()).collect();
        for model in models {
            let provider = provider.clone();
            items.push(SelectionItem {
                name: model.display_name.clone(),
                description: Some(model.description.clone()),
                actions: vec![Box::new(move |tx| {
                    // Reuse the provider picker for effort; never emit an in-place model update.
                    tx.send(AppEvent::OpenProviderReasoning {
                        provider: provider.clone(),
                        model: model.clone(),
                    });
                })],
                dismiss_on_select: true,
                ..Default::default()
            });
        }
        if let Some(error) = error {
            items.push(SelectionItem {
                name: error,
                is_disabled: true,
                ..Default::default()
            });
        }
        self.show_model_selection_view(
            ids,
            SelectionViewParams {
                view_id: Some(PROVIDER_MODELS_VIEW),
                title: Some(format!("New {} conversation", provider.name)),
                items,
                ..SelectionViewParams::picker()
            },
        );
    }

    pub(crate) fn show_provider_reasoning(
        &mut self,
        provider: &ModelProviderOption,
        model: &ModelPreset,
    ) {
        // A late poll must not replace this provider's effort menu.
        self.model_popup_request = None;
        let efforts = reasoning_choices(model);
        let selected = (self.session_draft.is_some()
            && self.config.model_provider_id == provider.id
            && self.current_model() == model.model)
            .then(|| self.current_reasoning_effort())
            .flatten()
            .unwrap_or_else(|| model.default_reasoning_effort.clone());
        let initial_selected_idx = efforts.iter().position(|effort| *effort == selected);
        self.bottom_pane.show_selection_view(SelectionViewParams {
            view_id: self.session_draft.map(|_| PROVIDER_MODELS_VIEW),
            title: Some(if self.session_draft.is_some() {
                "Reasoning effort".into()
            } else {
                format!("New {} conversation", provider.name)
            }),
            subtitle: Some(model.display_name.clone()),
            initial_selected_idx,
            items: efforts
                .into_iter()
                .map(|effort| {
                    let choice = ProviderModelChoice {
                        provider: provider.clone(),
                        model: model.clone(),
                        effort: effort.clone(),
                    };
                    SelectionItem {
                        name: effort.to_string(),
                        actions: vec![Box::new(move |tx| {
                            tx.send(AppEvent::ProviderModel(ProviderModelEvent::Start(
                                Box::new(choice.clone()),
                            )));
                        })],
                        dismiss_on_select: true,
                        ..Default::default()
                    }
                })
                .collect(),
            ..SelectionViewParams::picker()
        });
    }
}
