//! Builds reviewer instructions from the resolved model and trusted policy template.

use codex_features::Feature;
use codex_guardian_reviewer::reviewer_instructions;
use codex_login::AuthManager;
use codex_models_manager::manager::ModelsManager;
use codex_prompts::ResolvedModelMessages;
use codex_protocol::models::BaseInstructionsProvenance;
use codex_protocol::openai_models::CatalogModel;
use codex_protocol::openai_models::ModelInfo;
use std::borrow::Cow;

use crate::config::Config;
use crate::config::NetworkProxySpec;
use crate::context::ContextualUserFragment;
use crate::context::GuardianConversationHistory;
use crate::guardian_review::ReviewRetrieval;

pub use super::reviewer_catalog::guardian_policy_model;
pub(crate) use super::reviewer_catalog::resolve_review_model;

/// Adds the captured model, policy prompt and live network rules before reuse selection.
#[allow(clippy::too_many_arguments)]
pub fn build_guardian_review_session_config(
    mut guardian_config: Config,
    live_network_config: Option<codex_network_proxy::NetworkProxyConfig>,
    active_model: &str,
    reasoning_effort: Option<codex_protocol::openai_models::ReasoningEffort>,
    reasoning_summary: codex_protocol::config_types::ReasoningSummary,
    personality: Option<codex_protocol::config_types::Personality>,
    model_messages: ResolvedModelMessages<'_>,
    deny_threshold_basis_points: Option<u16>,
    retrieval: ReviewRetrieval,
    managed_reviewer: Option<&ModelInfo>,
) -> anyhow::Result<Config> {
    guardian_config.model = Some(active_model.to_owned());
    guardian_config.model_reasoning_effort = reasoning_effort;
    guardian_config.model_reasoning_summary = Some(reasoning_summary);
    guardian_config.personality = personality;
    // Managed rules need a template with policy slots unless the host supplies its own.
    let policy_template = match guardian_config.guardian_policy_template.as_deref() {
        Some(template) => template,
        None if let Some(template) = managed_reviewer
            .map(ResolvedModelMessages::from_model)
            .map(|messages| messages.auto_review().policy_template)
            .filter(|template| template.contains("{{ tenant_policy_config }}")) =>
        {
            template
        }
        None if guardian_config.requires_trusted_guardian_template() => {
            ResolvedModelMessages::bundled()
                .auto_review()
                .policy_template
        }
        None => model_messages.auto_review().policy_template,
    };
    let retrieval_guidance = match &retrieval {
        ReviewRetrieval::ConversationHistory
            if guardian_config
                .features
                .enabled(Feature::GuardianConversationHistoryTools)
                && guardian_config.features.enabled(Feature::Apps) =>
        {
            GuardianConversationHistory {
                prompt: guardian_config
                    .guardian_conversation_history_prompt
                    .as_deref(),
            }
            .render()
            .into_text()
            .map(Cow::Owned)
        }
        ReviewRetrieval::ConversationHistory => None,
        ReviewRetrieval::Extension(prompt) => Some(Cow::Borrowed(prompt.as_ref())),
    };
    let instructions = reviewer_instructions(
        guardian_config.guardian_transcript_mode,
        guardian_config.resolve_guardian_policy(model_messages),
        guardian_config.guardian_extra_policy.as_deref(),
        policy_template,
        deny_threshold_basis_points,
        retrieval_guidance.as_deref(),
    );
    guardian_config.base_instructions = Some(instructions);
    guardian_config.base_instructions_provenance = Some(BaseInstructionsProvenance::Custom);
    if let Some(live_network_config) = live_network_config
        && guardian_config.permissions.network.is_some()
    {
        let network_constraints = guardian_config
            .config_layer_stack
            .requirements()
            .network
            .as_ref()
            .map(|network| network.value.clone());
        guardian_config.permissions.network = Some(NetworkProxySpec::from_config_and_constraints(
            live_network_config,
            network_constraints,
            guardian_config.permissions.permission_profile(),
        )?);
    }
    Ok(guardian_config)
}

/// Only a live first-party assignment can supply a managed reviewer's metadata.
/// The header follows the assignment even when the host or bundled template wins.
pub(super) fn managed_reviewer(
    context: &super::GuardianReviewContext,
    manager: &dyn ModelsManager,
    publisher: &dyn ModelsManager,
    selected: &CatalogModel,
) -> Option<ModelInfo> {
    use codex_config::RequirementSource;
    use codex_model_provider::provider_uses_first_party_auth_path;
    use codex_model_provider_info::OPENAI_PROVIDER_ID;
    use codex_protocol::openai_models::ModelOrigin;

    let turn = context.turn();
    let config = &turn.config;
    let parent = &context.model_info;
    let provider = turn.provider.info();
    if !matches!(
        config
            .config_layer_stack
            .requirements()
            .guardian_policy_config_source,
        Some(RequirementSource::EnterpriseManaged { .. })
    ) || config
        .config_layer_stack
        .requirements_toml()
        .guardian_policy_config
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())?
        != config.guardian_policy_config.as_deref()?
        || config.model_provider_id != OPENAI_PROVIDER_ID
        || !provider.is_openai()
        || !provider_uses_first_party_auth_path(provider)
        || provider.base_url.is_some()
        || provider.model_catalog_url.is_some()
        || config.model_catalog.is_some()
        || parent.origin != ModelOrigin::Provider
        || selected.origin != ModelOrigin::Provider
        || !manager
            .auth_manager()
            .is_some_and(AuthManager::current_auth_uses_codex_backend)
    {
        return None;
    }
    // Provider metadata can come from disk. Verify the assignment and read the
    // exact reviewer's template from one response for the current credentials.
    let catalog = manager.authenticated_publication(publisher)?;
    let live_parent = catalog.iter().find(|entry| entry.slug == parent.slug)?;
    let assigned = live_parent
        .auto_review_model_override
        .as_deref()
        .unwrap_or_else(|| turn.provider.approval_review_preferred_model());
    if live_parent.auto_review_model_override != parent.auto_review_model_override
        || assigned != selected.slug
    {
        return None;
    }
    catalog
        .iter()
        .filter(|entry| entry.slug == selected.slug)
        .min_by_key(|entry| entry.priority)
        .cloned()
}
