use super::LiveModelCatalog;
use super::ModelsManager;
use super::ModelsManagerFuture;
use super::OpenAiModelsManager;
use super::RefreshStrategy;
use super::StaticModelsManager;
use codex_http_client::HttpClientFactory;
use codex_protocol::error::CodexErrorDetails;
use codex_protocol::error::Result;
use codex_protocol::openai_models::ModelsResponse;

/// TELOS(recoverable-sign-in): authoritative consumers retain recoverable auth failures.
pub trait AuthoritativeCatalog: Send + Sync {
    /// Accept only a current network response for this exact provider and login.
    fn authenticated_publication(
        &self,
        _publisher: &dyn ModelsManager,
    ) -> Option<std::sync::Arc<[codex_protocol::openai_models::ModelInfo]>> {
        None
    }

    /// Adopt a matching cache publication without queuing behind discovery. Return the
    /// age of the resulting provider snapshot, if available.
    fn try_sync_cached_catalog(&self) -> ModelsManagerFuture<'_, Option<std::time::Duration>> {
        Box::pin(async { None })
    }

    fn live_catalog(&self) -> ModelsManagerFuture<'_, Option<LiveModelCatalog>> {
        Box::pin(async { None })
    }

    fn adopt_live_catalog(&self, _publication: LiveModelCatalog) -> ModelsManagerFuture<'_, ()> {
        Box::pin(async {})
    }

    fn authoritative_catalog(
        &self,
        strategy: RefreshStrategy,
        factory: HttpClientFactory,
    ) -> ModelsManagerFuture<'_, Result<ModelsResponse>>;
}

impl AuthoritativeCatalog for OpenAiModelsManager {
    fn authenticated_publication(
        &self,
        publisher: &dyn ModelsManager,
    ) -> Option<std::sync::Arc<[codex_protocol::openai_models::ModelInfo]>> {
        let updates = publisher.model_catalog_updates()?;
        let published = updates.borrow().clone()?;
        if self.api_key_discovery_disabled()
            || self.endpoint_client.identity().as_ref() != Some(&published.identity)
        {
            return None;
        }
        // The publisher may have switched accounts or refreshed since the snapshot.
        let current = publisher.refreshed_model_catalog()?;
        std::sync::Arc::ptr_eq(&current, &published.models).then_some(current)
    }

    fn try_sync_cached_catalog(&self) -> ModelsManagerFuture<'_, Option<std::time::Duration>> {
        Box::pin(async move {
            let _permit = self.catalog_refresh.try_acquire().ok()?;
            if self.api_key_discovery_disabled() {
                return None;
            }
            self.try_load_cache(super::CatalogLoadMode::Refresh(RefreshStrategy::Offline))
                .await;
            let state = self.remote_models.read().await;
            if !self.catalog_is_initialized(&state)
                || state.entry.fetched_at == chrono::DateTime::<chrono::Utc>::MIN_UTC
            {
                return None;
            }
            Some(
                (chrono::Utc::now() - state.entry.fetched_at)
                    .to_std()
                    .unwrap_or_default(),
            )
        })
    }

    fn live_catalog(&self) -> ModelsManagerFuture<'_, Option<LiveModelCatalog>> {
        self.snapshot_live_catalog()
    }

    fn adopt_live_catalog(&self, publication: LiveModelCatalog) -> ModelsManagerFuture<'_, ()> {
        self.apply_live_catalog(publication)
    }

    fn authoritative_catalog(
        &self,
        strategy: RefreshStrategy,
        factory: HttpClientFactory,
    ) -> ModelsManagerFuture<'_, Result<ModelsResponse>> {
        Box::pin(async move {
            if let Err(error) = self.refresh_available_models(strategy, &factory).await {
                if matches!(error.details(), CodexErrorDetails::SignInRequired(_)) {
                    return Err(error);
                }
                tracing::error!("failed to refresh available models: {error}");
            }
            Ok(ModelsResponse {
                models: self.get_remote_models().await,
            })
        })
    }
}

impl AuthoritativeCatalog for StaticModelsManager {
    fn authoritative_catalog(
        &self,
        strategy: RefreshStrategy,
        factory: HttpClientFactory,
    ) -> ModelsManagerFuture<'_, Result<ModelsResponse>> {
        Box::pin(async move { Ok(self.raw_model_catalog(strategy, factory).await) })
    }
}
