#[path = "authoritative_catalog.rs"]
mod authoritative_catalog;
#[path = "live_catalog.rs"]
mod live_catalog;
use super::cache::FileModelsCache;
use crate::ModelCatalogOriginator;
use crate::cache::ModelsCache;
use crate::cache::ModelsCacheEntry;
use crate::catalog::CatalogModel;
use crate::catalog::CatalogSelection;
use crate::catalog::CatalogState;
use crate::catalog::ModelOrigin;
use crate::catalog::SelectedCatalog;
use crate::collaboration_mode_presets::builtin_collaboration_mode_presets;
use crate::config::ModelsManagerConfig;
use crate::lookup::CatalogLookupPurpose;
use crate::lookup::LookupOutcome;
use crate::lookup::Resolution;
use crate::model_info;
pub use authoritative_catalog::AuthoritativeCatalog;
use chrono::DateTime;
use chrono::Utc;
use codex_http_client::HttpClientFactory;
use codex_login::AuthManager;
use codex_protocol::auth::AuthMode;
use codex_protocol::config_types::CollaborationModeMask;
use codex_protocol::error::CodexErrorDetails;
use codex_protocol::error::Result as CoreResult;
use codex_protocol::openai_models::ModelInfo;
use codex_protocol::openai_models::ModelPreset;
use codex_protocol::openai_models::ModelVisibility;
use codex_protocol::openai_models::ModelsResponse;
pub use live_catalog::LiveModelCatalog;
use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::LazyLock;
use std::time::Duration;
use tokio::sync::RwLock;
use tokio::sync::TryLockError;
use tokio::sync::watch;
use tracing::Instrument as _;
use tracing::error;
use tracing::info;

const DEFAULT_MODEL_CACHE_TTL: Duration = Duration::from_secs(300);

// The embedded catalog cannot change during this process. Preserve the existing empty fallback
// on parse failure, and share the parsed data until a caller needs an owned catalog to mutate.
static BUNDLED_MODELS: LazyLock<Vec<ModelInfo>> =
    LazyLock::new(|| load_remote_models_from_file().unwrap_or_default());

/// Remote endpoint used by the OpenAI-compatible model manager.
///
/// Implementations own provider-specific auth and transport details. The model
/// manager owns refresh policy, cache behavior, and catalog merging; it calls
/// this endpoint only when it decides a remote refresh should happen.
pub trait ModelsEndpointClient: fmt::Debug + Send + Sync {
    /// Provider metadata policy, applied to resolved catalog entries and missing-model
    /// fallbacks before explicit configuration overrides.
    fn model_info_normalizer(&self) -> fn(ModelInfo, ModelOrigin) -> ModelInfo {
        |model, _origin| model
    }

    /// Catalog available without a successful remote read. Non-OpenAI providers
    /// must not inherit bundled GPT choices or merge them into their own catalog.
    fn fallback_models(&self) -> Vec<ModelInfo> {
        BUNDLED_MODELS.to_vec()
    }

    /// Return an endpoint whose requests and identity use this catalog originator.
    fn for_originator(
        &self,
        _originator: ModelCatalogOriginator,
    ) -> Option<Arc<dyn ModelsEndpointClient>> {
        None
    }

    /// Opaque identity of the current provider and credentials, without resolving auth.
    ///
    /// Must distinguish provider routing and authenticated principals within the
    /// manager and cache's caller-established scope.
    /// Return `None` when identity is unavailable; cached catalog reuse is then disabled.
    fn identity(&self) -> Option<String>;

    /// Returns whether this provider can authenticate command-scoped requests.
    fn has_command_auth(&self) -> bool;

    /// Returns whether the currently resolved auth can use Codex backend-only models.
    fn uses_codex_backend(&self) -> ModelsEndpointFuture<'_, bool>;

    /// Current auth for a direct OpenAI route where bundled metadata applies.
    fn bundled_model_auth(&self) -> Option<AuthMode> {
        None
    }

    /// Whether the inference route supports tool search without model metadata.
    fn supports_tool_search_fallback(&self) -> bool {
        false
    }

    /// Returns whether this provider supports an authoritative catalog with OpenAI API keys.
    fn supports_api_key_models(&self) -> bool {
        false
    }

    /// Whether the catalog can be fetched without login, API-key, or command auth.
    /// Owned local adapters must not depend on an unrelated OpenAI credential.
    fn supports_unauthenticated_catalog(&self) -> bool {
        false
    }

    /// Returns whether explicit provider configuration supplies API-key authentication.
    /// This takes precedence over any unrelated first-party login used by the picker.
    fn has_provider_api_key(&self) -> bool {
        false
    }

    /// Whether this custom provider can serve a Codex catalog using its gateway credentials.
    fn supports_gateway_catalog(&self) -> bool {
        false
    }

    /// Determines whether this provider uses API key auth to fetch the model catalog.
    fn uses_api_key_auth(&self, login: Option<AuthMode>) -> bool {
        self.has_provider_api_key() || login == Some(AuthMode::ApiKey)
    }

    /// Fetches the latest remote model catalog and optional ETag.
    fn list_models<'a>(
        &'a self,
        client_version: &'a str,
        http_client_factory: HttpClientFactory,
    ) -> ModelsEndpointFuture<'a, CoreResult<ModelsEndpointResponse>>;
}

/// Catalog and validation metadata captured using the credentials for one request.
#[derive(Debug)]
pub struct ModelsEndpointResponse {
    pub models: Vec<ModelInfo>,
    pub etag: Option<String>,
    /// Identity of the credentials actually used to fetch this catalog.
    /// Successful responses must always identify their provider and authentication scope.
    pub identity: String,
}

pub type ModelsEndpointFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Strategy for refreshing available models.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshStrategy {
    /// Use the current in-memory catalog without loading cache or fetching from the network.
    InMemory,
    /// Always fetch from the network, ignoring cache.
    Online,
    /// Only use cached data, never fetch from the network.
    Offline,
    /// Use cache if available and fresh, otherwise fetch from the network.
    OnlineIfUncached,
}

impl RefreshStrategy {
    const fn as_str(self) -> &'static str {
        match self {
            Self::InMemory => "in_memory",
            Self::Online => "online",
            Self::Offline => "offline",
            Self::OnlineIfUncached => "online_if_uncached",
        }
    }
}

impl fmt::Display for RefreshStrategy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Initialization preserves a loaded snapshot; explicit refreshes follow their requested policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CatalogLoadMode {
    Initialize,
    Refresh(RefreshStrategy),
}

type SharedModelsEndpointClient = Arc<dyn ModelsEndpointClient>;

/// A successful in-process provider response, before bundled fallback is merged in.
#[derive(Debug)]
pub struct RefreshedModelCatalog {
    identity: String,
    models: Arc<[ModelInfo]>,
}

/// Coordinates model discovery plus cached metadata on disk.
// TELOS(recoverable-sign-in): authoritative readers opt into typed sign-in failures.
pub trait ModelsManager: fmt::Debug + Send + Sync + AuthoritativeCatalog {
    /// Provider metadata policy that also governs cold and unavailable catalogs.
    /// Normalization precedes explicit configuration overrides, including context limits.
    fn model_info_normalizer(&self) -> fn(ModelInfo, ModelOrigin) -> ModelInfo {
        |model, _origin| model
    }

    /// Initialize a newly selected catalog without replacing an already-loaded snapshot.
    /// Stateful managers must check readiness for their current provider and credentials;
    /// a successful empty catalog is initialized too. Static catalogs need no work.
    fn ensure_initialized(
        &self,
        http_client_factory: HttpClientFactory,
    ) -> ModelsManagerFuture<'_, ()>;

    /// Observe successful provider refreshes and invalidations, never cache-only reads.
    fn model_catalog_updates(&self) -> Option<watch::Receiver<Option<Arc<RefreshedModelCatalog>>>> {
        None
    }

    /// Latest successful provider response, only while its credentials are still current.
    fn refreshed_model_catalog(&self) -> Option<Arc<[ModelInfo]>> {
        None
    }

    /// Refresh already-created originator catalogs using their own endpoint and credentials.
    fn refresh_originator_catalogs(
        &self,
        _http_client_factory: HttpClientFactory,
    ) -> ModelsManagerFuture<'_, ()> {
        Box::pin(std::future::ready(()))
    }

    /// Select an isolated catalog for a supported thread originator. `None` retains this manager.
    fn for_originator(&self, _originator: &str) -> Option<SharedModelsManager> {
        None
    }

    /// Update API-key discovery for this catalog and its derived catalogs.
    /// Static catalogs ignore this setting.
    fn set_api_key_model_discovery_enabled(&self, _enabled: bool) {}

    /// List all available models, refreshing according to the specified strategy.
    ///
    /// Returns model presets sorted by priority and filtered by auth mode and visibility.
    fn list_models(
        &self,
        refresh_strategy: RefreshStrategy,
        http_client_factory: HttpClientFactory,
    ) -> ModelsManagerFuture<'_, Vec<ModelPreset>> {
        Box::pin(
            async move {
                let catalog = self
                    .raw_model_catalog(refresh_strategy, http_client_factory)
                    .await;
                self.build_available_models(catalog.models)
            }
            .instrument(tracing::info_span!(
                "list_models",
                refresh_strategy = %refresh_strategy
            )),
        )
    }

    /// Project model metadata from the source-aware read, using its refresh and fallback policy.
    fn raw_model_catalog(
        &self,
        refresh_strategy: RefreshStrategy,
        http_client_factory: HttpClientFactory,
    ) -> ModelsManagerFuture<'_, ModelsResponse> {
        Box::pin(async move {
            ModelsResponse {
                models: self
                    .model_catalog_with_origins(refresh_strategy, http_client_factory)
                    .await
                    .into_iter()
                    .map(|entry| Arc::unwrap_or_clone(entry.model))
                    .collect(),
            }
        })
    }

    /// Return model metadata and its locally determined source from the same snapshot.
    /// Implement refresh, error handling, and fallback here for both catalog views.
    fn model_catalog_with_origins(
        &self,
        refresh_strategy: RefreshStrategy,
        http_client_factory: HttpClientFactory,
    ) -> ModelsManagerFuture<'_, Vec<CatalogModel>>;

    /// Best-effort refresh when the in-memory catalog belongs to different credentials.
    /// Static catalogs need no refresh. Failures follow the catalog's fallback policy.
    fn refresh_after_auth_change(
        &self,
        _http_client_factory: HttpClientFactory,
    ) -> ModelsManagerFuture<'_, ()> {
        Box::pin(std::future::ready(()))
    }

    /// Return the current in-memory remote model catalog without refreshing or loading cache state.
    fn get_remote_models(&self) -> ModelsManagerFuture<'_, Vec<ModelInfo>>;

    /// Forget account-dependent metadata before switching a conversation's credentials.
    fn invalidate_account(&self) -> ModelsManagerFuture<'_, ()> {
        Box::pin(async {})
    }

    /// Attempt to return the current in-memory remote model catalog without blocking.
    ///
    /// Returns an error if the internal lock cannot be acquired.
    fn try_get_remote_models(&self) -> Result<Vec<ModelInfo>, TryLockError>;

    /// Return the auth manager used for picker filtering.
    fn auth_manager(&self) -> Option<&AuthManager>;

    /// Build picker-ready presets from the active catalog snapshot.
    fn build_available_models(&self, mut remote_models: Vec<ModelInfo>) -> Vec<ModelPreset> {
        remote_models.sort_by_key(|model| model.priority);

        let mut presets: Vec<ModelPreset> = remote_models.into_iter().map(Into::into).collect();
        let uses_codex_backend = self
            .auth_manager()
            .is_some_and(AuthManager::current_auth_uses_codex_backend);
        presets = ModelPreset::filter_by_auth(presets, uses_codex_backend);

        ModelPreset::mark_default_by_picker_visibility(&mut presets);

        presets
    }

    /// List collaboration mode presets.
    ///
    /// Returns a static set of presets seeded with the configured model.
    fn list_collaboration_modes(&self) -> Vec<CollaborationModeMask>;

    /// Attempt to list models without blocking, using the current cached state.
    ///
    /// Returns an error if the internal lock cannot be acquired.
    fn try_list_models(&self) -> Result<Vec<ModelPreset>, TryLockError> {
        let remote_models = self.try_get_remote_models()?;
        Ok(self.build_available_models(remote_models))
    }

    // todo(aibrahim): should be visible to core only and sent on session_configured event
    /// Get the model identifier to use, refreshing according to the specified strategy.
    ///
    /// If `model` is provided, preserves it unless the implementation supports and the policy
    /// allows provider fallback. Otherwise selects the default based on auth mode and available
    /// models.
    fn get_default_model<'a>(
        &'a self,
        model: &'a Option<String>,
        allow_provider_model_fallback: bool,
        refresh_strategy: RefreshStrategy,
        http_client_factory: HttpClientFactory,
    ) -> ModelsManagerFuture<'a, String> {
        Box::pin(
            async move {
                if let Some(model) = model.as_ref() {
                    return model.to_string();
                }
                default_model_from_available(
                    self.list_models(refresh_strategy, http_client_factory)
                        .await,
                )
            }
            .instrument(tracing::info_span!(
                "get_default_model",
                model.provided = model.is_some(),
                allow_provider_model_fallback,
                refresh_strategy = %refresh_strategy
            )),
        )
    }

    // todo(aibrahim): look if we can tighten it to pub(crate)
    /// Resolve model metadata and its source, preserving provenance through config adjustments.
    fn get_model_info<'a>(
        &'a self,
        model: &'a str,
        config: &'a ModelsManagerConfig,
    ) -> ModelsManagerFuture<'a, CatalogModel>;

    /// Refresh models if the provided ETag differs from the cached ETag.
    ///
    /// Uses `Online` strategy to fetch latest models when ETags differ.
    fn refresh_if_new_etag(
        &self,
        etag: String,
        http_client_factory: HttpClientFactory,
    ) -> ModelsManagerFuture<'_, ()>;
}

pub type ModelsManagerFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Shared model manager handle used across runtime services.
pub type SharedModelsManager = Arc<dyn ModelsManager>;

/// Explicit catalogs suppress provider fallback. Auth and discovery settings are
/// still evaluated when models are requested.
#[derive(Debug)]
enum CatalogSource {
    Default,
    ExplicitProvider,
}

impl CatalogSource {
    fn fallback_models(&self, endpoint: &dyn ModelsEndpointClient) -> Option<Vec<ModelInfo>> {
        match self {
            Self::Default => Some(endpoint.fallback_models()),
            Self::ExplicitProvider => None,
        }
    }
}

/// Cache policy and live feature state shared by catalogs with different request credentials.
#[derive(Clone, Debug, Default)]
pub struct ModelCatalogSettings {
    cache: Option<Arc<dyn ModelsCache>>,
    pub api_key_model_discovery_default: bool,
    // Before the host publishes a live change, each thread uses its configured default.
    live_discovery: Arc<std::sync::Mutex<Option<bool>>>,
}

impl ModelCatalogSettings {
    pub fn disk(codex_home: PathBuf) -> Self {
        Self::with_cache(Arc::new(FileModelsCache::new(
            codex_home.join("models_cache.json"),
            DEFAULT_MODEL_CACHE_TTL,
        )))
    }

    /// Construct disk settings from an already selected provider cache path.
    pub fn disk_file(cache_path: PathBuf) -> Self {
        Self::with_cache(Arc::new(FileModelsCache::new(
            cache_path,
            DEFAULT_MODEL_CACHE_TTL,
        )))
    }

    pub fn with_cache(cache: Arc<dyn ModelsCache>) -> Self {
        Self {
            cache: Some(cache),
            ..Self::default()
        }
    }

    /// Keep custom storage scope, but isolate ordinary disk catalogs by provider filename.
    pub fn for_file_name(mut self, file_name: &str) -> Self {
        if let Some(cache) = self
            .cache
            .as_ref()
            .and_then(|cache| cache.for_file_name(file_name))
        {
            self.cache = Some(cache);
        }
        self
    }

    pub fn set_api_key_model_discovery_enabled(&self, enabled: bool) {
        *self
            .live_discovery
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(enabled);
    }

    fn api_key_model_discovery_enabled(&self) -> bool {
        self.live_discovery
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .unwrap_or(self.api_key_model_discovery_default)
    }
}

/// OpenAI-compatible model manager backed by bundled models, cache, and `/models`.
#[derive(Debug)]
pub struct OpenAiModelsManager {
    catalog_refresh: tokio::sync::Semaphore,
    originator_managers: std::sync::Mutex<HashMap<ModelCatalogOriginator, SharedModelsManager>>,
    remote_models: RwLock<CatalogState>,
    catalog_updates: watch::Sender<Option<Arc<RefreshedModelCatalog>>>,
    settings: ModelCatalogSettings,
    endpoint_client: SharedModelsEndpointClient,
    catalog_source: CatalogSource,
    auth_manager: Option<Arc<AuthManager>>,
}

/// Static model manager backed by an authoritative in-process catalog.
#[derive(Debug)]
pub struct StaticModelsManager {
    remote_models: Vec<ModelInfo>,
    auth_manager: Option<Arc<AuthManager>>,
    model_info_normalizer: fn(ModelInfo, ModelOrigin) -> ModelInfo,
    origin: ModelOrigin,
}

impl OpenAiModelsManager {
    /// Construct an OpenAI-compatible remote model manager that caches its
    /// catalog in the file at `cache_path`.
    pub fn new(
        cache_path: PathBuf,
        endpoint_client: Arc<dyn ModelsEndpointClient>,
        auth_manager: Option<Arc<AuthManager>>,
    ) -> Self {
        Self::with_settings(
            ModelCatalogSettings::with_cache(Arc::new(FileModelsCache::new(
                cache_path,
                DEFAULT_MODEL_CACHE_TTL,
            ))),
            endpoint_client,
            auth_manager,
        )
    }

    /// Construct an OpenAI-compatible model manager with caching disabled.
    pub fn new_without_cache(
        endpoint_client: Arc<dyn ModelsEndpointClient>,
        auth_manager: Option<Arc<AuthManager>>,
    ) -> Self {
        Self::with_settings(
            ModelCatalogSettings::default(),
            endpoint_client,
            auth_manager,
        )
    }

    /// Constructs an OpenAI-compatible model manager with a caller-provided cache.
    ///
    /// The cache is consulted by cache-aware refresh strategies. Cache misses and backend errors
    /// fall back to the models endpoint, and cache write failures do not fail model discovery.
    pub fn new_with_cache(
        cache: Arc<dyn ModelsCache>,
        endpoint_client: Arc<dyn ModelsEndpointClient>,
        auth_manager: Option<Arc<AuthManager>>,
    ) -> Self {
        Self::with_settings(
            ModelCatalogSettings::with_cache(cache),
            endpoint_client,
            auth_manager,
        )
    }

    pub fn with_settings(
        settings: ModelCatalogSettings,
        endpoint_client: Arc<dyn ModelsEndpointClient>,
        auth_manager: Option<Arc<AuthManager>>,
    ) -> Self {
        let remote_models = endpoint_client.fallback_models();
        Self {
            catalog_refresh: tokio::sync::Semaphore::new(/*permits*/ 1),
            originator_managers: std::sync::Mutex::new(HashMap::new()),
            catalog_updates: watch::Sender::new(None),
            remote_models: RwLock::new(CatalogState::bundled(ModelsCacheEntry {
                fetched_at: Utc::now(),
                etag: None,
                client_version: Some(crate::client_version_to_whole()),
                identity: endpoint_client.identity(),
                models: remote_models,
            })),
            settings,
            endpoint_client,
            catalog_source: CatalogSource::Default,
            auth_manager,
        }
    }

    /// Configure a newly constructed manager to use only the provider's explicit catalog.
    /// Clear the bundled seed before sharing it; the existing auth identity must be retained.
    pub fn with_provider_catalog(mut self) -> Self {
        self.catalog_source = CatalogSource::ExplicitProvider;
        self.remote_models.get_mut().entry.models.clear();
        self
    }
}

impl StaticModelsManager {
    /// Construct a static model manager from an authoritative catalog.
    pub fn new(
        auth_manager: Option<Arc<AuthManager>>,
        model_catalog: ModelsResponse,
        origin: ModelOrigin,
    ) -> Self {
        Self::new_with_model_info_normalizer(
            auth_manager,
            model_catalog,
            |model, _origin| model,
            origin,
        )
    }

    /// Construct an authoritative catalog with provider-owned metadata policy that
    /// remains active when a selected model has no catalog entry.
    pub fn new_with_model_info_normalizer(
        auth_manager: Option<Arc<AuthManager>>,
        model_catalog: ModelsResponse,
        model_info_normalizer: fn(ModelInfo, ModelOrigin) -> ModelInfo,
        origin: ModelOrigin,
    ) -> Self {
        Self {
            remote_models: model_catalog.models,
            auth_manager,
            model_info_normalizer,
            origin,
        }
    }
}

impl ModelsManager for OpenAiModelsManager {
    fn model_info_normalizer(&self) -> fn(ModelInfo, ModelOrigin) -> ModelInfo {
        self.endpoint_client.model_info_normalizer()
    }

    fn invalidate_account(&self) -> ModelsManagerFuture<'_, ()> {
        Box::pin(async move {
            // An old in-flight response must finish publishing before invalidation.
            let _refresh = self
                .catalog_refresh
                .acquire()
                .await
                .unwrap_or_else(|_| unreachable!("catalog refresh semaphore is never closed"));
            self.catalog_updates.send_replace(None);
            *self.remote_models.write().await = CatalogState::bundled(ModelsCacheEntry {
                fetched_at: Utc::now(),
                etag: None,
                client_version: Some(crate::client_version_to_whole()),
                identity: self.endpoint_client.identity(),
                models: self
                    .catalog_source
                    .fallback_models(self.endpoint_client.as_ref())
                    .unwrap_or_default(),
            });
        })
    }

    fn ensure_initialized(
        &self,
        http_client_factory: HttpClientFactory,
    ) -> ModelsManagerFuture<'_, ()> {
        Box::pin(async move {
            // Resolve lazy credentials before checking the selected catalog's identity.
            self.should_refresh_models().await;
            let initialized = {
                let state = self.remote_models.read().await;
                self.catalog_is_initialized(&state).then(|| {
                    let selection = if self.api_key_discovery_disabled() {
                        CatalogSelection::DiscoveryDisabled
                    } else {
                        CatalogSelection::CurrentSnapshot
                    };
                    Resolution::Snapshot.selected(&state, selection)
                })
            };
            if let Some(outcome) = initialized {
                outcome.record();
                return;
            }
            let resolution = self
                .load_catalog(CatalogLoadMode::Initialize, &http_client_factory)
                .await
                .unwrap_or_else(|err| {
                    error!("failed to initialize model catalog: {err}");
                    Resolution::Failed
                });
            let state = self.remote_models.read().await;
            let selected = self.models_for_entry(&state.entry);
            let outcome = resolution.selected(&state, selected.selection);
            drop(state);
            outcome.record();
        })
    }

    fn model_catalog_updates(&self) -> Option<watch::Receiver<Option<Arc<RefreshedModelCatalog>>>> {
        Some(self.catalog_updates.subscribe())
    }

    fn refreshed_model_catalog(&self) -> Option<Arc<[ModelInfo]>> {
        let catalog = self.catalog_updates.borrow();
        let catalog = catalog.as_ref()?;
        if self.api_key_discovery_disabled()
            || self.endpoint_client.identity().as_ref() != Some(&catalog.identity)
        {
            return None;
        }
        Some(Arc::clone(&catalog.models))
    }

    fn refresh_originator_catalogs(
        &self,
        http_client_factory: HttpClientFactory,
    ) -> ModelsManagerFuture<'_, ()> {
        let managers: Vec<_> = self
            .originator_managers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .cloned()
            .collect();
        Box::pin(async move {
            for manager in managers {
                CatalogLookupPurpose::Maintenance
                    .scope(
                        manager.list_models(RefreshStrategy::Online, http_client_factory.clone()),
                    )
                    .await;
            }
        })
    }

    fn model_catalog_with_origins(
        &self,
        refresh_strategy: RefreshStrategy,
        http_client_factory: HttpClientFactory,
    ) -> ModelsManagerFuture<'_, Vec<CatalogModel>> {
        Box::pin(async move {
            let resolution = if refresh_strategy == RefreshStrategy::InMemory {
                Resolution::Snapshot
            } else {
                self.load_catalog(
                    CatalogLoadMode::Refresh(refresh_strategy),
                    &http_client_factory,
                )
                .await
                .unwrap_or_else(|err| {
                    error!("failed to refresh available models: {err}");
                    Resolution::Failed
                })
            };
            let state = self.remote_models.read().await;
            let selected = self.models_for_entry(&state.entry);
            let outcome = resolution.selected(&state, selected.selection);
            let catalog = state.model_catalog(selected);
            drop(state);
            outcome.record();
            catalog
        })
    }

    fn for_originator(&self, originator: &str) -> Option<SharedModelsManager> {
        let originator = ModelCatalogOriginator::from_originator(originator)?;
        let mut managers = self
            .originator_managers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(manager) = managers.get(&originator) {
            return Some(Arc::clone(manager));
        }
        let endpoint = self.endpoint_client.for_originator(originator)?;
        // A backend that cannot partition must not overwrite the default catalog.
        let mut settings = self.settings.clone();
        settings.cache = settings
            .cache
            .as_ref()
            .and_then(|cache| cache.for_originator(originator));
        let mut manager = Self::with_settings(settings, endpoint, self.auth_manager.clone());
        if matches!(self.catalog_source, CatalogSource::ExplicitProvider) {
            manager = manager.with_provider_catalog();
        }
        let manager: SharedModelsManager = Arc::new(manager);
        managers.insert(originator, Arc::clone(&manager));
        Some(manager)
    }

    fn set_api_key_model_discovery_enabled(&self, enabled: bool) {
        self.settings.set_api_key_model_discovery_enabled(enabled);
    }

    fn refresh_after_auth_change(
        &self,
        http_client_factory: HttpClientFactory,
    ) -> ModelsManagerFuture<'_, ()> {
        Box::pin(async move {
            let refresh = async {
                // Resolve lazy command credentials before comparing catalog identities.
                if !self.should_refresh_models().await {
                    return Ok(());
                }
                let identity = self.endpoint_client.identity();
                if identity.is_some() && self.remote_models.read().await.entry.identity == identity
                {
                    return Ok(());
                }
                self.refresh_available_models(
                    RefreshStrategy::OnlineIfUncached,
                    &http_client_factory,
                )
                .await
            };
            // Include auth resolution and cache access in the best-effort deadline.
            if !matches!(
                tokio::time::timeout(Duration::from_secs(/*secs*/ 5), refresh).await,
                Ok(Ok(()))
            ) {
                tracing::warn!("model catalog refresh after auth change failed or timed out");
            }
        })
    }

    fn get_remote_models(&self) -> ModelsManagerFuture<'_, Vec<ModelInfo>> {
        Box::pin(async move { self.read_snapshot(self.remote_models.read().await) })
    }

    fn try_get_remote_models(&self) -> Result<Vec<ModelInfo>, TryLockError> {
        let state = self
            .remote_models
            .try_read()
            .inspect_err(|_| LookupOutcome::BUSY.record())?;
        Ok(self.read_snapshot(state))
    }

    fn auth_manager(&self) -> Option<&AuthManager> {
        self.auth_manager.as_deref()
    }

    #[tracing::instrument(skip_all, fields(model = model))]
    fn get_model_info<'a>(
        &'a self,
        model: &'a str,
        config: &'a ModelsManagerConfig,
    ) -> ModelsManagerFuture<'a, CatalogModel> {
        Box::pin(async move {
            let remote = {
                let entry = self.remote_models.read().await;
                let selected = self.models_for_entry(&entry.entry);
                let models = &selected.models;
                let model = match &self.catalog_source {
                    CatalogSource::Default => find_model_from_candidates(model, models),
                    CatalogSource::ExplicitProvider => models
                        .iter()
                        .find(|candidate| candidate.slug == model)
                        .cloned(),
                };
                model.map(|model| CatalogModel {
                    origin: entry.model_origin(&selected, &model.slug),
                    model: model.into(),
                })
            };
            // Recover settings for a requested model without adding it to the provider's picker.
            let remote = remote.or_else(|| {
                if config.model_catalog.is_some() {
                    return None;
                }
                let bundled = self.catalog_source.fallback_models(self.endpoint_client.as_ref())?;
                let auth = self.endpoint_client.bundled_model_auth()?;
                let Some(entry) = bundled.iter().find(|entry| entry.slug == model) else {
                    if !auth.has_chatgpt_account() {
                        return None;
                    }
                    // Keep the bundled default's instructions, tools and request format together.
                    let default = bundled
                        .iter()
                        .filter(|entry| entry.visibility == ModelVisibility::List)
                        .min_by_key(|entry| entry.priority)?;
                    tracing::warn!("Unknown ChatGPT model. Using the bundled default's metadata.");
                    return Some(CatalogModel {
                        model: ModelInfo {
                            display_name: model.to_owned(),
                            ..default.clone()
                        }
                        .into(),
                        origin: ModelOrigin::Synthetic,
                    });
                };
                (auth.uses_codex_backend() || entry.supported_in_api).then(|| CatalogModel {
                    model: entry.clone().into(),
                    origin: ModelOrigin::Bundled,
                })
            });
            let mut resolved =
                construct_model_info(model, remote, config, self.model_info_normalizer());
            // Sending every tool schema can exhaust the context even after compaction.
            if resolved.origin == ModelOrigin::Synthetic
                && config.model_catalog.is_none()
                && self.endpoint_client.supports_tool_search_fallback()
            {
                resolved.supports_search_tool = true;
            }
            resolved
        })
    }

    fn list_collaboration_modes(&self) -> Vec<CollaborationModeMask> {
        builtin_collaboration_mode_presets()
    }

    fn refresh_if_new_etag(
        &self,
        etag: String,
        http_client_factory: HttpClientFactory,
    ) -> ModelsManagerFuture<'_, ()> {
        Box::pin(OpenAiModelsManager::refresh_if_new_etag(
            self,
            etag,
            http_client_factory,
        ))
    }
}

impl OpenAiModelsManager {
    fn read_snapshot(
        &self,
        state: tokio::sync::RwLockReadGuard<'_, CatalogState>,
    ) -> Vec<ModelInfo> {
        let selected = self.models_for_entry(&state.entry);
        let outcome = Resolution::Snapshot.selected(&state, selected.selection);
        let models = selected.models.into_owned();
        drop(state);
        outcome.record();
        models
    }

    fn catalog_is_initialized(&self, catalog: &CatalogState) -> bool {
        catalog.initialized
            && catalog.entry.identity.is_some()
            && catalog.entry.identity == self.endpoint_client.identity()
    }

    /// Selects the catalog available under the current provider and auth identity.
    fn models_for_entry<'a>(&self, entry: &'a ModelsCacheEntry) -> SelectedCatalog<'a> {
        let selection = if self.api_key_discovery_disabled() {
            CatalogSelection::DiscoveryDisabled
        } else if entry.identity.is_some() && entry.identity == self.endpoint_client.identity() {
            CatalogSelection::CurrentSnapshot
        } else {
            CatalogSelection::Fallback
        };
        let models = match selection {
            CatalogSelection::CurrentSnapshot => Cow::Borrowed(entry.models.as_slice()),
            CatalogSelection::DiscoveryDisabled | CatalogSelection::Fallback => Cow::Owned(
                self.catalog_source
                    .fallback_models(self.endpoint_client.as_ref())
                    .unwrap_or_default(),
            ),
        };
        SelectedCatalog { selection, models }
    }

    async fn refresh_if_new_etag(&self, etag: String, http_client_factory: HttpClientFactory) {
        let refresh_guard = self
            .catalog_refresh
            .acquire()
            .await
            .unwrap_or_else(|_| unreachable!("catalog refresh semaphore is never closed"));
        let (identity, current_etag) = {
            let entry = self.remote_models.read().await;
            (entry.entry.identity.clone(), entry.entry.etag.clone())
        };
        let identity = identity.filter(|id| Some(id) == self.endpoint_client.identity().as_ref());
        let (result, matched_identity) = match (identity.as_deref(), current_etag.as_deref()) {
            (Some(id), Some(cached)) if cached == etag => ("match", Some(id)),
            (Some(_), Some(_)) => ("mismatch", None),
            _ => ("no_baseline", None),
        };
        if let Some(metrics) = codex_otel::global() {
            let _ = metrics.counter(
                "codex.remote_models.etag_hint",
                /*inc*/ 1,
                &[("result", result)],
            );
        }
        if let Some(identity) = matched_identity {
            if let Some(cache) = self.settings.cache.as_ref()
                && let Err(err) = cache
                    .refresh_ttl(&crate::client_version_to_whole(), identity, &etag)
                    .await
            {
                error!("failed to renew cache TTL: {err}");
            }
            return;
        }
        drop(refresh_guard);
        if let Err(err) = self
            .refresh_available_models(RefreshStrategy::Online, &http_client_factory)
            .await
        {
            error!("failed to refresh available models: {err}");
        }
    }

    /// Refresh available models according to the specified strategy.
    async fn refresh_available_models(
        &self,
        refresh_strategy: RefreshStrategy,
        http_client_factory: &HttpClientFactory,
    ) -> CoreResult<()> {
        CatalogLookupPurpose::Maintenance
            .scope(self.load_catalog(
                CatalogLoadMode::Refresh(refresh_strategy),
                http_client_factory,
            ))
            .await
            .map(|_| ())
    }

    async fn load_catalog(
        &self,
        mode: CatalogLoadMode,
        http_client_factory: &HttpClientFactory,
    ) -> CoreResult<Resolution> {
        let refresh = self
            .catalog_refresh
            .acquire()
            .await
            .unwrap_or_else(|_| unreachable!("catalog refresh semaphore is never closed"));
        // API-key discovery must be enabled and supported before reusing a remote catalog.
        // Otherwise even a matching cache from an earlier run would bypass bundled-only behavior.
        // Command-auth providers retain their existing discovery behavior.
        if self.api_key_discovery_disabled() {
            return Ok(Resolution::Disabled);
        }
        let should_refresh = self.should_refresh_models().await;
        if mode == CatalogLoadMode::Initialize
            && self.catalog_is_initialized(&*self.remote_models.read().await)
        {
            return Ok(Resolution::Snapshot);
        }
        if !should_refresh {
            if matches!(
                mode,
                CatalogLoadMode::Initialize
                    | CatalogLoadMode::Refresh(
                        RefreshStrategy::Offline | RefreshStrategy::OnlineIfUncached
                    )
            ) {
                return Ok(self
                    .try_load_cache(mode)
                    .await
                    .unwrap_or(Resolution::Snapshot));
            }
            return Ok(Resolution::Snapshot);
        }
        match mode {
            CatalogLoadMode::Refresh(RefreshStrategy::InMemory) => Ok(Resolution::Snapshot),
            CatalogLoadMode::Refresh(RefreshStrategy::Offline) => Ok(self
                .try_load_cache(mode)
                .await
                .unwrap_or(Resolution::Snapshot)),
            CatalogLoadMode::Initialize
            | CatalogLoadMode::Refresh(RefreshStrategy::OnlineIfUncached) => {
                if let Some(resolution) = self.try_load_cache(mode).await {
                    return Ok(resolution);
                }
                self.fetch_and_update_models(http_client_factory, mode, refresh)
                    .await
            }
            CatalogLoadMode::Refresh(RefreshStrategy::Online) => {
                self.fetch_and_update_models(http_client_factory, mode, refresh)
                    .await
            }
        }
    }

    async fn fetch_and_update_models(
        &self,
        http_client_factory: &HttpClientFactory,
        mode: CatalogLoadMode,
        refresh: tokio::sync::SemaphorePermit<'_>,
    ) -> CoreResult<Resolution> {
        let client_version = crate::client_version_to_whole();
        let request_identity = self.endpoint_client.identity();
        let ModelsEndpointResponse {
            models,
            etag,
            identity,
        } = match self
            .endpoint_client
            .list_models(&client_version, http_client_factory.clone())
            .await
        {
            Ok(response) => response,
            Err(error) => {
                // A failed fetch is not an authoritative empty catalog. Keep the last
                // successful snapshot (and its original freshness) unless access was
                // explicitly rejected. Provider/auth identity checks still govern reuse.
                let implicit_gateway = matches!(self.catalog_source, CatalogSource::Default)
                    && self.endpoint_client.supports_gateway_catalog();
                let is_provider_catalog = implicit_gateway
                    || matches!(self.catalog_source, CatalogSource::ExplicitProvider);
                let access_denied = matches!(error.http_status_code_value(), Some(401 | 403));
                let credentials_rejected = matches!(
                    error.details(),
                    CodexErrorDetails::SignInRequired(_)
                        | CodexErrorDetails::RefreshTokenFailed(_)
                        | CodexErrorDetails::GatewayLoginRequired(_)
                );

                if is_provider_catalog && (access_denied || credentials_rejected)
                    || matches!(error.details(), CodexErrorDetails::SignInRequired(_))
                {
                    {
                        let mut current = self.remote_models.write().await;
                        let CatalogState {
                            entry: current,
                            provider_model_ids,
                            initialized,
                            ..
                        } = &mut *current;
                        if request_identity != self.endpoint_client.identity() {
                            return Err(error);
                        }
                        // Keep this failure in memory even if persistent invalidation fails.
                        current.fetched_at = DateTime::<Utc>::MIN_UTC;
                        current.models.clear();
                        provider_model_ids.clear();
                        current.etag = None;
                        // An optional gateway endpoint can deny catalog access without
                        // denying inference. Keep the rejected identity to fence stale caches.
                        if implicit_gateway && !credentials_rejected {
                            current.models = self.endpoint_client.fallback_models();
                        }
                        current.identity.clone_from(&request_identity);
                        *initialized = true;
                        self.catalog_updates.send_replace(None);
                    }
                    if let Some(identity) = request_identity
                        && let Some(cache) = self.settings.cache.as_ref()
                    {
                        let invalidation = async {
                            if let Some(mut entry) = CatalogLookupPurpose::Maintenance
                                .scope(cache.load(&client_version))
                                .await?
                                && entry.identity.as_deref() == Some(&identity)
                                && entry.client_version.as_deref() == Some(&client_version)
                            {
                                // Preserve backend lookup keys, but force a cache miss after restart.
                                entry.fetched_at = DateTime::<Utc>::MIN_UTC;
                                entry.etag = None;
                                entry.models.clear();
                                cache.store(&entry).await?;
                            }
                            Ok::<_, crate::cache::ModelsCacheError>(())
                        };
                        if let Err(err) = invalidation.await {
                            error!("failed to invalidate models cache: {err}");
                        }
                    }
                }
                if implicit_gateway && !credentials_rejected {
                    // Automatic discovery is optional. Let the picker use the available catalog.
                    tracing::debug!(%error, "gateway model catalog unavailable");
                    return Ok(Resolution::Failed);
                }
                return Err(error);
            }
        };
        if Some(&identity) != self.endpoint_client.identity().as_ref()
            || (mode == CatalogLoadMode::Initialize
                && self.catalog_is_initialized(&*self.remote_models.read().await))
        {
            return Ok(Resolution::Fetched(None));
        }
        let refreshed = Arc::new(RefreshedModelCatalog {
            identity: identity.clone(),
            models: models.clone().into(),
        });
        let entry = ModelsCacheEntry {
            fetched_at: Utc::now(),
            etag,
            client_version: Some(client_version),
            identity: Some(identity),
            models,
        };
        // Storage latency cannot stall a new account or an explicit refresh.
        // Publication below rejects an older completion after this authority is released.
        drop(refresh);
        if let Some(cache) = self.settings.cache.as_ref()
            && let Err(err) = cache.store(&entry).await
        {
            error!("failed to write models cache: {err}");
        }
        let (generation, repair) = {
            let mut current = self.remote_models.write().await;
            if self.apply_remote_models(&mut current, entry, mode) {
                self.catalog_updates.send_replace(Some(refreshed));
                (Some(current.generation), None)
            } else {
                let mut entry = current.entry.clone();
                entry
                    .models
                    .retain(|model| current.provider_model_ids.contains(&model.slug));
                (None, Some(entry))
            }
        };
        if let Some(entry) = repair
            && let Some(cache) = self.settings.cache.as_ref()
            && let Err(err) = cache.store(&entry).await
        {
            error!("failed to retain newer models cache: {err}");
        }
        Ok(Resolution::Fetched(generation))
    }

    fn supports_api_key_discovery(&self) -> bool {
        self.endpoint_client.supports_api_key_models()
            && !self.endpoint_client.has_command_auth()
            && self.uses_api_key_auth()
    }

    // A runtime opt-out must hide catalogs fetched before the flag was disabled, too.
    fn api_key_discovery_disabled(&self) -> bool {
        self.uses_api_key_auth()
            && !self.endpoint_client.supports_unauthenticated_catalog()
            && !self.endpoint_client.has_command_auth()
            && (!self.endpoint_client.supports_api_key_models()
                || !self.settings.api_key_model_discovery_enabled())
    }

    fn uses_api_key_auth(&self) -> bool {
        self.endpoint_client.uses_api_key_auth(
            self.auth_manager
                .as_ref()
                .and_then(|manager| manager.auth_mode()),
        )
    }

    async fn should_refresh_models(&self) -> bool {
        self.endpoint_client.supports_unauthenticated_catalog()
            || self.endpoint_client.supports_gateway_catalog()
            || self.endpoint_client.uses_codex_backend().await
            || self.endpoint_client.has_command_auth()
            || self.supports_api_key_discovery()
    }

    /// Publish only while the request identity still matches, including after async storage.
    fn apply_remote_models(
        &self,
        current: &mut CatalogState,
        entry: ModelsCacheEntry,
        mode: CatalogLoadMode,
    ) -> bool {
        // A refresh may finish while initialization awaits cache or network I/O.
        // Check under the write lock so initialization cannot replace its loaded snapshot.
        if entry.identity != self.endpoint_client.identity()
            || (current.initialized && current.entry.fetched_at > entry.fetched_at)
            || (mode == CatalogLoadMode::Initialize && self.catalog_is_initialized(current))
        {
            return false;
        }
        let mut catalog = CatalogState::provider(entry);
        let entry = &mut catalog.entry;
        let remote_only = entry
            .models
            .iter()
            .any(|model| model.visibility == ModelVisibility::List)
            && (self.supports_api_key_discovery()
                || self.auth_manager.as_ref().is_some_and(|auth_manager| {
                    auth_manager
                        .auth_mode()
                        .is_some_and(AuthMode::has_chatgpt_account)
                }));
        if !remote_only
            && !self.endpoint_client.supports_gateway_catalog()
            && let Some(mut models) = self
                .catalog_source
                .fallback_models(self.endpoint_client.as_ref())
        {
            for model in std::mem::take(&mut entry.models) {
                if let Some(index) = models
                    .iter()
                    .position(|existing| existing.slug == model.slug)
                {
                    models[index] = model;
                } else {
                    models.push(model);
                }
            }
            entry.models = models;
        }
        catalog.generation = current.generation.wrapping_add(1);
        *current = catalog;
        true
    }

    /// Attempt to satisfy the refresh from the cache when it matches the provider and TTL.
    async fn try_load_cache(&self, mode: CatalogLoadMode) -> Option<Resolution> {
        let cache = self.settings.cache.as_ref()?;
        let _timer =
            codex_otel::start_global_timer("codex.remote_models.load_cache.duration_ms", &[]);
        let client_version = crate::client_version_to_whole();
        info!(client_version, "models cache: evaluating cache eligibility");
        let identity = self.endpoint_client.identity()?;
        {
            let current = self.remote_models.read().await;
            // An access rejection must not be replaced by stale cache data if invalidation failed.
            if current.entry.fetched_at == DateTime::<Utc>::MIN_UTC
                && current.entry.identity.as_ref() == Some(&identity)
            {
                return None;
            }
        }
        let (cache_entry, layer) = match cache.load_with_source(&client_version).await {
            Ok(Some(cache_entry)) => cache_entry,
            Ok(None) => {
                info!("models cache: no usable cache entry");
                return None;
            }
            Err(err) => {
                error!("failed to load models cache: {err}");
                return None;
            }
        };
        if cache_entry.fetched_at == DateTime::<Utc>::MIN_UTC {
            return None;
        }
        if cache_entry.client_version.as_deref() != Some(client_version.as_str()) {
            info!(
                expected_version = client_version,
                cached_version = ?cache_entry.client_version,
                "models cache: cache version mismatch"
            );
            return None;
        }
        if cache_entry.identity.as_ref() != Some(&identity)
            || self.endpoint_client.identity().as_ref() != Some(&identity)
        {
            info!("models cache: provider or auth identity mismatch");
            return None;
        }
        let mut current = self.remote_models.write().await;
        if mode == CatalogLoadMode::Initialize && self.catalog_is_initialized(&current) {
            return Some(Resolution::Snapshot);
        }
        self.apply_remote_models(&mut current, cache_entry, mode)
            .then_some(Resolution::Cached(layer, current.generation))
    }
}

impl ModelsManager for StaticModelsManager {
    fn model_info_normalizer(&self) -> fn(ModelInfo, ModelOrigin) -> ModelInfo {
        self.model_info_normalizer
    }

    fn ensure_initialized(
        &self,
        _http_client_factory: HttpClientFactory,
    ) -> ModelsManagerFuture<'_, ()> {
        Box::pin(std::future::ready(()))
    }

    fn model_catalog_with_origins(
        &self,
        _refresh_strategy: RefreshStrategy,
        _http_client_factory: HttpClientFactory,
    ) -> ModelsManagerFuture<'_, Vec<CatalogModel>> {
        Box::pin(async move {
            self.remote_models
                .iter()
                .cloned()
                .map(|model| CatalogModel {
                    model: model.into(),
                    origin: self.origin,
                })
                .collect()
        })
    }
    #[tracing::instrument(skip_all, fields(model = model))]
    fn get_model_info<'a>(
        &'a self,
        model: &'a str,
        config: &'a ModelsManagerConfig,
    ) -> ModelsManagerFuture<'a, CatalogModel> {
        Box::pin(async move {
            construct_model_info_from_candidates(
                model,
                &self.remote_models,
                self.origin,
                config,
                self.model_info_normalizer(),
            )
        })
    }

    fn get_default_model<'a>(
        &'a self,
        model: &'a Option<String>,
        allow_provider_model_fallback: bool,
        refresh_strategy: RefreshStrategy,
        http_client_factory: HttpClientFactory,
    ) -> ModelsManagerFuture<'a, String> {
        Box::pin(
            async move {
                let available_models = self
                    .list_models(refresh_strategy, http_client_factory)
                    .await;
                let requested_model = model.as_deref();

                if allow_provider_model_fallback {
                    if requested_model_is_available(requested_model, &available_models)
                        && let Some(requested_model) = requested_model
                    {
                        return requested_model.to_string();
                    }
                    return default_model_from_available(available_models);
                }

                model
                    .clone()
                    .unwrap_or_else(|| default_model_from_available(available_models))
            }
            .instrument(tracing::info_span!(
                "get_default_model",
                model.provided = model.is_some(),
                allow_provider_model_fallback,
                refresh_strategy = %refresh_strategy
            )),
        )
    }

    fn get_remote_models(&self) -> ModelsManagerFuture<'_, Vec<ModelInfo>> {
        Box::pin(async { self.remote_models.clone() })
    }

    fn try_get_remote_models(&self) -> Result<Vec<ModelInfo>, TryLockError> {
        Ok(self.remote_models.clone())
    }

    fn auth_manager(&self) -> Option<&AuthManager> {
        self.auth_manager.as_deref()
    }

    fn list_collaboration_modes(&self) -> Vec<CollaborationModeMask> {
        builtin_collaboration_mode_presets()
    }

    fn refresh_if_new_etag(
        &self,
        _etag: String,
        _http_client_factory: HttpClientFactory,
    ) -> ModelsManagerFuture<'_, ()> {
        Box::pin(async {})
    }
}

fn load_remote_models_from_file() -> Result<Vec<ModelInfo>, std::io::Error> {
    Ok(crate::bundled_models_response()?.models)
}

fn default_model_from_available(available: Vec<ModelPreset>) -> String {
    available
        .iter()
        .find(|model| model.is_default)
        .or_else(|| available.first())
        .map(|model| model.model.clone())
        .unwrap_or_default()
}

fn requested_model_is_available(
    requested_model: Option<&str>,
    available_models: &[ModelPreset],
) -> bool {
    requested_model.is_some_and(|requested_model| {
        available_models
            .iter()
            .any(|available_model| available_model.model == requested_model)
    })
}

fn find_model_by_longest_prefix(model: &str, candidates: &[ModelInfo]) -> Option<ModelInfo> {
    let mut best: Option<ModelInfo> = None;
    for candidate in candidates {
        if !model.starts_with(&candidate.slug) {
            continue;
        }
        let is_better_match = if let Some(current) = best.as_ref() {
            candidate.slug.len() > current.slug.len()
        } else {
            true
        };
        if is_better_match {
            best = Some(candidate.clone());
        }
    }
    best
}

fn find_model_by_namespaced_suffix(model: &str, candidates: &[ModelInfo]) -> Option<ModelInfo> {
    // Retry metadata lookup for a single namespaced slug like `namespace/model-name`.
    //
    // This only strips one leading namespace segment and only when the namespace looks
    // like a simple provider id to avoid broadly matching arbitrary aliases.
    let (namespace, suffix) = model.split_once('/')?;
    if suffix.contains('/') {
        return None;
    }
    if namespace.is_empty()
        || !namespace
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return None;
    }
    find_model_by_longest_prefix(suffix, candidates)
}

/// Selects owned model metadata without applying configuration overrides.
fn find_model_from_candidates(model: &str, candidates: &[ModelInfo]) -> Option<ModelInfo> {
    // First use the normal longest-prefix match. If that misses, allow a narrowly scoped
    // retry for namespaced slugs like `custom/gpt-5.3-codex`.
    find_model_by_longest_prefix(model, candidates)
        .or_else(|| find_model_by_namespaced_suffix(model, candidates))
}

pub(crate) fn construct_model_info_from_candidates(
    model: &str,
    candidates: &[ModelInfo],
    origin: ModelOrigin,
    config: &ModelsManagerConfig,
    normalize: fn(ModelInfo, ModelOrigin) -> ModelInfo,
) -> CatalogModel {
    let remote = find_model_from_candidates(model, candidates).map(|model| CatalogModel {
        model: model.into(),
        origin,
    });
    construct_model_info(model, remote, config, normalize)
}

fn construct_model_info(
    model: &str,
    remote: Option<CatalogModel>,
    config: &ModelsManagerConfig,
    normalize: fn(ModelInfo, ModelOrigin) -> ModelInfo,
) -> CatalogModel {
    let mut resolved = remote.unwrap_or_else(|| CatalogModel {
        model: model_info::model_info_from_slug(model).into(),
        origin: ModelOrigin::Synthetic,
    });
    let mut metadata = Arc::unwrap_or_clone(resolved.model);
    metadata.slug = model.to_owned();
    resolved.model =
        model_info::with_config_overrides(normalize(metadata, resolved.origin), config).into();
    resolved
}

#[cfg(test)]
#[path = "manager_tests.rs"]
mod tests;
