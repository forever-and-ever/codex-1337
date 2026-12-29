use crate::agent::control::ProviderAccountSelection;
use crate::config::Config;
use codex_config::read_openrouter_config;
use codex_model_provider_info::ModelProviderAdapter;
use codex_models_manager::manager::RefreshStrategy;
use codex_models_manager::manager::SharedModelsManager;
use codex_protocol::KeyName;
use codex_protocol::error::CodexErr;
use codex_protocol::error::Result;
use std::sync::Arc;

/// A rejected summary may shed older items, but not pending mail or the
/// latest user task. The last envelope is the compactor's own instruction.
pub(crate) fn can_trim_summary_input(items: &[codex_history::ResponseItemEnvelope]) -> bool {
    let [first, rest @ .., _prompt] = items else {
        return false;
    };
    if matches!(
        first.item,
        codex_protocol::models::ResponseItem::AgentMessage { .. }
    ) && let Some(seq) = crate::compact_pending_input::pending_mail_sequence(items)
        && crate::compact_pending_input::is_retained_pending_mail(first, seq)
    {
        return false;
    }
    rest.iter()
        .any(|item| crate::context_manager::is_user_turn_boundary(&item.item))
}

pub(crate) fn normalize_batch_selector(config: &mut Config) {
    if config.model_provider.adapter == ModelProviderAdapter::OpenRouter
        && let Some(base) = config
            .model
            .as_deref()
            .and_then(|model| model.strip_suffix(":batch"))
    {
        config.model = Some(base.to_owned());
        config.openrouter_transport = codex_protocol::openrouter::OpenRouterTransport::Batch;
    }
}

pub(crate) fn catalog(config: &Config, key: &KeyName) -> SharedModelsManager {
    codex_model_provider::openrouter::shared_catalog(
        &config.codex_home,
        config
            .model_provider
            .base_url
            .as_deref()
            .unwrap_or("https://openrouter.ai/api/v1"),
        config.http_client_factory(),
        Some(key),
    )
}

pub(crate) fn initial_account(
    adapter: ModelProviderAdapter,
    selected: Option<Arc<ProviderAccountSelection>>,
) -> Option<Arc<ProviderAccountSelection>> {
    match adapter {
        ModelProviderAdapter::ClaudeSubscription => selected.filter(|selection| {
            matches!(
                selection.as_ref(),
                ProviderAccountSelection::ClaudeSubscription { .. }
            )
        }),
        ModelProviderAdapter::OpenRouter => selected.filter(|selection| {
            matches!(
                selection.as_ref(),
                ProviderAccountSelection::OpenRouter { .. }
            )
        }),
        ModelProviderAdapter::OpenaiCompatible => None,
    }
}

pub(crate) async fn default_model(
    config: &Config,
    manager: &dyn codex_models_manager::manager::ModelsManager,
    allow_fallback: bool,
    refresh: RefreshStrategy,
) -> Result<String> {
    if config.model_provider.adapter == ModelProviderAdapter::OpenRouter {
        if let Some(model) = &config.model {
            return Ok(model.clone());
        }
        return read_openrouter_config(&config.codex_home)
            .await
            .map_err(|_| {
                CodexErr::InvalidRequest("Cannot read OpenRouter model preferences".into())
            })?
            .models
            .keys()
            .next()
            .map(ToString::to_string)
            .ok_or_else(|| {
                CodexErr::InvalidRequest(
                    "Add an OpenRouter model with /model, or name one with --model.".into(),
                )
            });
    }
    Ok(manager
        .get_default_model(
            &config.model,
            allow_fallback,
            refresh,
            config.http_client_factory(),
        )
        .await)
}

pub(crate) fn require_realtime(adapter: ModelProviderAdapter) -> Result<()> {
    match adapter {
        ModelProviderAdapter::OpenaiCompatible => Ok(()),
        ModelProviderAdapter::ClaudeSubscription => Err(CodexErr::InvalidRequest(
            "Realtime conversations are not supported by Claude subscriptions.".into(),
        )),
        // OpenRouter Responses does not expose OpenAI's realtime transport or model ids.
        ModelProviderAdapter::OpenRouter => Err(CodexErr::InvalidRequest(
            "Realtime conversations are not supported by OpenRouter.".into(),
        )),
    }
}
