use super::AgentControlInit;
use super::Arc;
use super::AuthManager;
use super::CodexErr;
use super::CodexResult;
use super::Config;
use super::EventMsg;
use super::InitialHistory;
use super::LocalAgentControl;
use super::RolloutItem;
use super::ThreadId;
use super::ThreadManager;
use super::ThreadManagerState;
use crate::agent::control::ProviderAccountSelection;
use crate::agent::control::ProviderAccountSelections;
use codex_model_provider_info::ModelProviderAdapter;

/// A live fork freezes committed credentials, never the family's pending retarget.
pub(crate) struct ForkAccountScope {
    provider_id: String,
    provider: codex_model_provider_info::ModelProviderInfo,
    auth: Arc<AuthManager>,
    selection: Option<ProviderAccountSelection>,
}

impl ForkAccountScope {
    /// The source's settings persistence permit must cover config and account capture.
    pub(super) async fn capture(
        source: &crate::session::session::Session,
        config: &Config,
    ) -> CodexResult<Self> {
        let auth = &source.services.auth_manager;
        let selection = source
            .services
            .model_client
            .provider_account_selection()
            .or_else(|| {
                config
                    .model_provider
                    .requires_openai_auth
                    .then(|| auth.selected_account_id())
                    .flatten()
                    .map(|id| ProviderAccountSelection::Chatgpt { id })
            });
        let auth = match &selection {
            Some(ProviderAccountSelection::Chatgpt { id }) => {
                auth.for_account(id).await.map_err(|error| {
                    CodexErr::InvalidRequest(format!("Cannot capture fork account: {error}"))
                })?
            }
            Some(
                ProviderAccountSelection::ClaudeSubscription { .. }
                | ProviderAccountSelection::OpenRouter { .. },
            )
            | None => Arc::clone(auth),
        };
        Ok(Self {
            provider_id: config.model_provider_id.clone(),
            provider: config.model_provider.clone(),
            auth,
            selection,
        })
    }

    pub(super) fn restore(
        &self,
        config: &Config,
        control: &LocalAgentControl,
    ) -> CodexResult<Arc<AuthManager>> {
        if self.provider_id != config.model_provider_id || self.provider != config.model_provider {
            return Err(CodexErr::InvalidRequest(
                "fork provider changed after its account scope was captured".into(),
            ));
        }
        if let Some(selection) = &self.selection {
            control
                .runtime
                .account_selection
                .select(&self.provider_id, selection.clone());
        }
        Ok(Arc::clone(&self.auth))
    }
}

impl super::StartThreadOptions {
    /// Only a new root can supply a payer. Resumes and forks have their own binding.
    pub fn pin_draft_account(&mut self, id: &str) -> CodexResult<()> {
        let config = &self.config;
        let selection = match config.model_provider.adapter {
            ModelProviderAdapter::ClaudeSubscription => {
                ProviderAccountSelection::ClaudeSubscription { id: id.to_owned() }
            }
            ModelProviderAdapter::OpenRouter => ProviderAccountSelection::OpenRouter {
                key: id.parse().map_err(CodexErr::InvalidRequest)?,
            },
            ModelProviderAdapter::OpenaiCompatible
                if config.model_provider.requires_openai_auth =>
            {
                ProviderAccountSelection::Chatgpt { id: id.to_owned() }
            }
            ModelProviderAdapter::OpenaiCompatible => {
                return Err(CodexErr::InvalidRequest(
                    "This provider does not use a saved login.".into(),
                ));
            }
        };
        self.thread_extension_init.insert(selection);
        Ok(())
    }
}

pub(crate) enum AccountInheritance {
    None,
    SameProvider(Arc<AuthManager>),
    OtherProvider,
}

impl ThreadManager {
    /// Resolves a fresh root conversation's account without creating a conversation.
    pub async fn auth_for_new_thread(
        &self,
        config: &Config,
        account_id: Option<&str>,
    ) -> CodexResult<Arc<AuthManager>> {
        if account_id.is_some()
            && config.model_provider.requires_openai_auth
            && (self.state.auth_manager.has_external_auth()
                || self
                    .state
                    .auth_manager
                    .auth_cached()
                    .is_some_and(|auth| !auth.is_chatgpt_auth()))
        {
            return Err(CodexErr::InvalidRequest(
                "This provider does not use a saved ChatGPT login.".into(),
            ));
        }
        let auth = account_auth_for_provider(
            config,
            &ProviderAccountSelections::default(),
            &self.state.auth_manager,
            account_id.map(str::to_owned),
            &AccountInheritance::None,
        )
        .await?
        .unwrap_or_else(|| self.state.auth_manager.clone());
        if account_id.is_some()
            && config.model_provider.requires_openai_auth
            && auth.auth_cached().is_none()
        {
            return Err(CodexErr::InvalidRequest(
                "ChatGPT account is no longer saved.".into(),
            ));
        }
        Ok(auth)
    }
}

impl ThreadManagerState {
    pub(super) async fn account_for_spawn(
        &self,
        config: &Config,
        history: &InitialHistory,
        parent: Option<ThreadId>,
        auth: &Arc<AuthManager>,
        agent_control: &AgentControlInit,
    ) -> CodexResult<Option<Arc<AuthManager>>> {
        let owner = match history {
            InitialHistory::Resumed(history) => Some(history.conversation_id),
            InitialHistory::Forked(_) => history.forked_from_id(),
            InitialHistory::New | InitialHistory::Cleared => None,
        };
        let persisted = history
            .get_rollout_items()
            .iter()
            .rev()
            .find_map(|item| match item {
                RolloutItem::EventMsg {
                    event: EventMsg::ThreadSettingsApplied(event),
                    ..
                } if owner.is_some()
                    && event.thread_id == owner
                    && event.thread_settings.model_provider_id == config.model_provider_id =>
                {
                    event.thread_settings.account_id.clone()
                }
                _ => None,
            });
        if config.model_provider.adapter == ModelProviderAdapter::OpenRouter {
            let selected = agent_control
                .runtime()
                .account_selection
                .get(&config.model_provider_id)
                .is_some_and(|selection| {
                    matches!(
                        selection.as_ref(),
                        ProviderAccountSelection::OpenRouter { .. }
                    )
                });
            if !selected {
                let key = match persisted {
                    Some(key) => Some(key.parse().map_err(CodexErr::InvalidRequest)?),
                    None => codex_config::read_openrouter_config(config.codex_home.as_path())
                        .await?
                        .default_key()
                        .cloned(),
                };
                if let Some(key) = key {
                    agent_control.runtime().account_selection.select(
                        &config.model_provider_id,
                        ProviderAccountSelection::OpenRouter { key },
                    );
                }
            }
            return Ok(None);
        }
        let inherited = if let Some(parent) = parent {
            // A resumed child can outlive its loaded parent. Its persisted
            // binding remains authoritative when the parent has been evicted.
            self.threads
                .read()
                .await
                .get(&parent)
                .map_or(AccountInheritance::None, |thread| {
                    if thread.session.provider_id == config.model_provider_id {
                        AccountInheritance::SameProvider(
                            thread.session.services.auth_manager.clone(),
                        )
                    } else {
                        // Incidental credentials carried by another provider are not a binding.
                        AccountInheritance::OtherProvider
                    }
                })
        } else {
            AccountInheritance::None
        };
        if config.model_provider.adapter.speaks_anthropic_messages()
            && config.model_provider.requires_openai_auth
        {
            return Err(CodexErr::InvalidRequest(
                "Claude subscription providers must disable OpenAI authentication".into(),
            ));
        }
        if !config.model_provider.requires_openai_auth {
            if config.model_provider.adapter.speaks_anthropic_messages() {
                let selected = agent_control
                    .runtime()
                    .account_selection
                    .get(&config.model_provider_id)
                    .filter(|selection| {
                        matches!(
                            selection.as_ref(),
                            ProviderAccountSelection::ClaudeSubscription { .. }
                        )
                    });
                if selected.is_none() {
                    let id = match persisted {
                        Some(id) => Some(id),
                        None if matches!(inherited, AccountInheritance::OtherProvider) => {
                            codex_config::read_account_preferences(config.codex_home.as_path())
                                .await?
                                .unwrap_or_else(|| config.wrangler.clone())
                                .default_claude_account
                        }
                        None => config.wrangler.default_claude_account.clone(),
                    };
                    if let Some(id) = id {
                        agent_control.runtime().account_selection.select(
                            &config.model_provider_id,
                            ProviderAccountSelection::ClaudeSubscription { id },
                        );
                    }
                }
            }
            // Never scope a provider-backed thread to an ambient ChatGPT login.
            return Ok(None);
        }
        account_auth_for_provider(
            config,
            &agent_control.runtime().account_selection,
            auth,
            persisted,
            &inherited,
        )
        .await
    }
}

pub(crate) async fn account_auth_for_provider(
    config: &Config,
    selections: &ProviderAccountSelections,
    auth: &Arc<AuthManager>,
    persisted: Option<String>,
    inheritance: &AccountInheritance,
) -> CodexResult<Option<Arc<AuthManager>>> {
    if !config.model_provider.requires_openai_auth {
        return Ok(None);
    }
    let inherited = match inheritance {
        AccountInheritance::SameProvider(auth) => Some(auth),
        AccountInheritance::None | AccountInheritance::OtherProvider => None,
    };
    let source = inherited.unwrap_or(auth);
    if persisted.is_none()
        && (source.has_external_auth()
            || source
                .auth_cached()
                .is_some_and(|auth| !auth.is_chatgpt_auth()))
    {
        return Ok(None);
    }
    let binding = selections
        .get(&config.model_provider_id)
        .and_then(|selection| match selection.as_ref() {
            ProviderAccountSelection::Chatgpt { id } => Some(id.clone()),
            ProviderAccountSelection::ClaudeSubscription { .. }
            | ProviderAccountSelection::OpenRouter { .. } => None,
        })
        .or(persisted)
        .or_else(|| inherited.and_then(|auth| auth.selected_account_id()));
    // Unbound conversations take the active login, read from storage so that neither a startup
    // snapshot nor another provider's incidental manager overrides a newer `/account` choice.
    let id = match binding {
        Some(id) => Some(id),
        None => source.active_account_id()?,
    };
    match id {
        Some(id) => source.for_account(&id).await.map(Some).map_err(|error| {
            CodexErr::InvalidRequest(format!("Cannot load conversation account: {error}"))
        }),
        None if codex_http_client::disclosure::grant_directory().is_some() => Err(
            CodexErr::InvalidRequest("Select an available ChatGPT login with /account".into()),
        ),
        None => Ok(None),
    }
}

#[cfg(test)]
#[tokio::test]
async fn promoted_claude_thread_keeps_its_payer_despite_a_scoped_chatgpt_manager()
-> anyhow::Result<()> {
    use super::StartThreadOptions;
    use super::ThreadSpawnRequest;
    use codex_login::CodexAuth;
    use codex_protocol::openai_models::AnthropicModelCapabilities;
    use codex_protocol::openai_models::AnthropicThinkingMode;
    use core_test_support::PathExt;

    let home = tempfile::tempdir()?;
    let mut config = Box::pin(crate::config::test_config()).await;
    config.codex_home = home.path().abs();
    config.cwd = home.path().abs();
    config.ephemeral = true;
    let manager = ThreadManager::with_models_provider_and_home_for_tests(
        CodexAuth::from_api_key("unused"),
        config.model_provider.clone(),
        home.path().to_owned(),
        Arc::new(codex_exec_server::EnvironmentManager::default_for_tests()),
    );
    // A live farm child can carry its parent's OpenAI manager into an independent root.
    let incidental = manager.auth_manager().for_account("parent:parent").await?;
    let account = codex_login::anthropic::AccountIdentity::new("child")?
        .id()
        .to_string();
    config.model_provider_id = codex_model_provider_info::CLAUDE_SUBSCRIPTION_PROVIDER_ID.into();
    config.model_provider = config.model_providers[&config.model_provider_id].clone();
    config.wrangler.default_claude_account = Some(account.clone());
    let mut catalog = codex_models_manager::bundled_models_response()?;
    catalog.models.truncate(1);
    let model = &mut catalog.models[0];
    "claude-haiku-4-5-20251001".clone_into(&mut model.slug);
    model.anthropic = Some(AnthropicModelCapabilities {
        thinking: AnthropicThinkingMode::Disabled,
        max_output_tokens: std::num::NonZeroU32::MIN,
        supported_efforts: Vec::new(),
        supports_structured_outputs: false,
    });
    config.model = Some(model.slug.clone());
    config.model_catalog = Some(catalog);
    let root = manager
        .state
        .spawn_thread(ThreadSpawnRequest::new(
            StartThreadOptions {
                environments: Some(Vec::new()),
                ..StartThreadOptions::new(config)
            },
            incidental,
            manager.agent_control(),
        ))
        .await?
        .thread;
    assert_eq!(
        root.thread_settings_snapshot().await.account_id,
        Some(account.clone())
    );
    assert_eq!(root.committed_provider_account_id(), Some(account));
    root.capture_provider().await?;
    root.shutdown_and_wait().await?;
    Ok(())
}
