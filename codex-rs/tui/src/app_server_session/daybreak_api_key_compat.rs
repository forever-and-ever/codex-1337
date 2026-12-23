//! Compatibility with servers that advertise cyber programs without accepting them for API keys,
//! including command-backed bearer tokens.
//! Remove when supported servers all forward API-key programs. Both callers pass raw catalogs.

use super::AppServerSession;
use super::thread_cwd_from_config;
use crate::legacy_core::config::Config;
use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::ConfigReadParams;
use codex_app_server_protocol::ConfigReadResponse;
use codex_app_server_protocol::ConfigRequirements;
use codex_app_server_protocol::RequestId;
use codex_config::ConfigLayerSource;
use codex_features::Feature;
use codex_protocol::ThreadId;
use codex_protocol::openai_models::ModelPreset;
use std::sync::Arc;

#[derive(Clone)]
pub(crate) struct DraftPolicy {
    requirements: Option<Arc<super::ConfigRequirementsReadResponse>>,
    api_key: ApiKeyPolicy,
}

impl DraftPolicy {
    pub(crate) async fn apply(
        self,
        account: &codex_app_server_protocol::GetAccountResponse,
        mut models: Vec<ModelPreset>,
    ) -> Vec<ModelPreset> {
        if let Some(requirements) = self.requirements {
            crate::service_tier_resolution::constrain_server_service_tiers(
                &mut models,
                &requirements,
            );
        }
        if matches!(
            account.account,
            Some(codex_app_server_protocol::Account::ApiKey {})
        ) {
            self.api_key.apply(models).await
        } else {
            models
        }
    }
}

#[derive(Clone)]
struct ApiKeyPolicy {
    startup_enabled: Option<bool>,
    thread_id: Option<ThreadId>,
    cwd: Option<String>,
    handle: super::AppServerRequestHandle,
    lookup: Arc<tokio::sync::Semaphore>,
}

impl ApiKeyPolicy {
    async fn apply(self, mut models: Vec<ModelPreset>) -> Vec<ModelPreset> {
        let Self {
            startup_enabled,
            thread_id,
            cwd,
            handle,
            lookup,
        } = self;
        if models
            .iter()
            .all(|model| model.available_access_programs.is_none())
        {
            return models;
        }
        // Serialize the reserved ID. This semaphore is never closed.
        let _permit = lookup.acquire().await;
        const ID: &str = "tui-daybreak-forwarding";
        let forwarding_enabled = if let Some(thread_id) = thread_id {
            let (tx, rx) = tokio::sync::oneshot::channel();
            crate::experimental_features::fetch(handle, Some(thread_id), ID, tx);
            rx.await.ok().and_then(Result::ok).is_some_and(|features| {
                features.iter().any(|feature| {
                    feature.name == Feature::ApiKeyCyberAccessPrograms.key() && feature.enabled
                })
            })
        } else if let Some(enabled) = startup_enabled {
            enabled
        } else {
            tokio::time::timeout(
                std::time::Duration::from_secs(/*secs*/ 5),
                handle.request_typed::<ConfigReadResponse>(ClientRequest::ConfigRead {
                    request_id: RequestId::String(ID.into()),
                    params: ConfigReadParams {
                        include_layers: false,
                        exclude_origins: None,
                        cwd,
                    },
                }),
            )
            .await
            .ok()
            .and_then(Result::ok)
            .and_then(|response| {
                response
                    .config
                    .additional
                    .get("features")?
                    .get(Feature::ApiKeyCyberAccessPrograms.key())?
                    .as_bool()
            })
            .unwrap_or(false)
        };
        if !forwarding_enabled {
            for model in &mut models {
                model.available_access_programs = None;
            }
        }
        models
    }
}

impl AppServerSession {
    pub(crate) fn constrain_api_key_models(
        &self,
        config: &Config,
        thread_id: Option<ThreadId>,
        requirements: Option<&ConfigRequirements>,
        models: Vec<ModelPreset>,
    ) -> impl Future<Output = Vec<ModelPreset>> + Send + 'static {
        self.api_key_policy(config, thread_id, requirements, None)
            .apply(models)
    }

    fn api_key_policy(
        &self,
        config: &Config,
        thread_id: Option<ThreadId>,
        requirements: Option<&ConfigRequirements>,
        remote_cwd: Option<&std::path::Path>,
    ) -> ApiKeyPolicy {
        let cli_override = config
            .config_layer_stack
            .origins()
            .get("features.api_key_cyber_access_programs")
            .is_some_and(|origin| matches!(origin.name, ConfigLayerSource::SessionFlags))
            .then(|| config.features.enabled(Feature::ApiKeyCyberAccessPrograms));
        let startup_enabled = requirements
            .and_then(|r| r.feature_requirements.as_ref())
            .and_then(|features| features.get(Feature::ApiKeyCyberAccessPrograms.key()))
            .copied()
            .or(cli_override);
        let cwd = thread_cwd_from_config(
            config,
            self.thread_params_mode(),
            remote_cwd.or_else(|| self.remote_cwd_override()),
        );
        ApiKeyPolicy {
            startup_enabled,
            thread_id,
            cwd,
            handle: self.request_handle(),
            lookup: Arc::clone(&self.daybreak_api_key_compat),
        }
    }

    pub(crate) fn draft_policy(
        &self,
        config: &Config,
        remote_cwd: Option<&std::path::Path>,
    ) -> DraftPolicy {
        DraftPolicy {
            requirements: self.catalog_requirements.clone(),
            api_key: self.api_key_policy(
                config,
                None,
                self.catalog_requirements
                    .as_ref()
                    .and_then(|response| response.requirements.as_ref()),
                remote_cwd,
            ),
        }
    }
}
