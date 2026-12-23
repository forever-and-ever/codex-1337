use std::collections::HashMap;
use std::collections::HashSet;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use crate::GatewayAuthManager;
use codex_api::AgentIdentityTelemetry;
use codex_api::ApiError;
use codex_api::ModelsClient;
use codex_api::RequestTelemetry;
use codex_api::ReqwestTransport;
use codex_api::TransportError;
use codex_api::auth_header_telemetry;
use codex_api::map_api_error;
use codex_features::RuntimeAuthMode;
use codex_feedback::FeedbackRequestTags;
use codex_feedback::emit_feedback_request_tags_with_auth_env;
use codex_http_client::ClientRouteClass;
use codex_http_client::HttpClientFactory;
use codex_login::AuthEnvTelemetry;
use codex_login::AuthManager;
use codex_login::CodexAuth;
use codex_login::collect_auth_env_telemetry;
use codex_login::default_client::ClientRedirectPolicy;
use codex_login::default_client::create_client_for_route_async;
use codex_model_provider_info::CHATGPT_CODEX_BASE_URL;
use codex_model_provider_info::GatewayOAuthConfig;
use codex_model_provider_info::ModelProviderAdapter;
use codex_model_provider_info::ModelProviderInfo;
use codex_models_manager::CatalogLookupPurpose;
use codex_models_manager::ModelCatalogOriginator;
use codex_models_manager::manager::ModelsEndpointClient;
use codex_models_manager::manager::ModelsEndpointFuture;
use codex_models_manager::manager::ModelsEndpointResponse;
use codex_otel::TelemetryAuthMode;
use codex_protocol::auth::AuthMode;
use codex_protocol::error::CodexErr;
use codex_protocol::error::Result as CoreResult;
use codex_protocol::openai_models::ModelInfo;
use codex_response_debug_context::extract_response_debug_context;
use codex_response_debug_context::telemetry_transport_error_message;
use codex_runtime_agent_instance::RuntimeAuthManager;
use http::HeaderMap;
use http::HeaderValue;
use http::Method;
use http::StatusCode;
use http::header::HeaderName;
use tokio::sync::Mutex;
use tokio::time::timeout;
use url::Url;

use crate::AnthropicAuthContext;
use crate::auth::agent_identity_telemetry;
use crate::auth::uses_fedramp_api_key;
use crate::combined_auth::compose_auth;
use crate::provider::resolve_api_provider;
use crate::request_setup::resolve_request_auth;

const MODELS_REFRESH_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_MODEL_CATALOG_BYTES: usize = 1024 * 1024;
const MODELS_ENDPOINT: &str = "/models";
const FEDRAMP_CODEX_BASE_URL: &str = "https://gov.chatgpt.com/backend-api/codex";

#[path = "catalog_credentials.rs"]
pub(crate) mod captured_credentials;

fn catalog_dispatch_target(request_url: &str) -> &'static str {
    CatalogLookupPurpose::dispatch_target(|expected| {
        let (Ok(expected), Ok(request)) = (url::Url::parse(expected), url::Url::parse(request_url))
        else {
            return false;
        };
        if expected[..url::Position::AfterPath] != request[..url::Position::AfterPath] {
            return false;
        }
        if expected.query().is_none() {
            return true;
        }
        let mut values_by_key = HashMap::<_, (Vec<_>, Vec<_>)>::new();
        for (key, value) in expected.query_pairs() {
            let (configured, _) = values_by_key.entry(key).or_default();
            configured.push(value);
        }
        for (key, value) in request.query_pairs() {
            if let Some((_, sent)) = values_by_key.get_mut(&key) {
                sent.push(value);
            }
        }
        values_by_key
            .values()
            .all(|(configured, sent)| match configured.as_slice() {
                // The builder can append the same provider parameter or client_version again.
                [value] => !sent.is_empty() && sent.iter().all(|sent_value| sent_value == value),
                _ => sent == configured,
            })
    })
}

// Only probe routes owned by the configured gateway. An explicit URL on another
// origin keeps its existing auth rules; automatic discovery must not widen token delivery.
fn supports_gateway_catalog(info: &ModelProviderInfo) -> bool {
    if info.is_openai() || info.adapter != ModelProviderAdapter::OpenaiCompatible {
        return false;
    }
    let Some(base) = info
        .base_url
        .as_deref()
        .and_then(|url| codex_http_client::validate_endpoint_url(url, "base_url").ok())
    else {
        return false;
    };
    match info.model_catalog_url.as_deref() {
        Some(url) => {
            info.gateway_oauth.is_some()
                && codex_http_client::validate_endpoint_url(url, "model_catalog_url")
                    .is_ok_and(|url| url.origin() == base.origin())
        }
        // Use only explicitly configured gateway credentials, never a login inferred
        // from another provider. Optional discovery cannot start a credential-export helper.
        None => {
            base.scheme() == "https"
                && base.query().is_none()
                && match info.gateway_oauth.as_ref() {
                    Some(gateway) => !gateway.uses_credential_export(),
                    None => info.env_key.is_some() || info.experimental_bearer_token.is_some(),
                }
        }
    }
}

fn is_provider_catalog(info: &ModelProviderInfo) -> bool {
    info.model_catalog_url.is_some() || supports_gateway_catalog(info)
}

/// Provider-owned OpenAI-compatible `/models` endpoint.
#[derive(Debug)]
pub(crate) struct OpenAiModelsEndpoint {
    provider_info: ModelProviderInfo,
    auth_manager: Option<Arc<AuthManager>>,
    gateway_auth_manager: Option<Result<Arc<GatewayAuthManager>, String>>,
    anthropic_auth_context: Option<Result<Arc<AnthropicAuthContext>, String>>,
    transport_builder: Arc<dyn ModelsTransportBuilder>,
    runtime_auth: Option<(Arc<RuntimeAuthManager>, RuntimeAuthMode)>,
    credential_guard: Option<Arc<dyn crate::ProviderCredentialGuard>>,
}

impl OpenAiModelsEndpoint {
    pub(crate) fn new(
        provider_info: ModelProviderInfo,
        auth_manager: Option<Arc<AuthManager>>,
        mut gateway_auth_manager: Option<Result<Arc<GatewayAuthManager>, String>>,
        anthropic_auth_context: Option<Result<Arc<AnthropicAuthContext>, String>>,
    ) -> Self {
        // Fetch with an existing gateway session; a catalog refresh must not open a browser.
        if supports_gateway_catalog(&provider_info)
            && let Some(Ok(manager)) = &mut gateway_auth_manager
        {
            *manager = manager.without_interactive_login();
        }
        let redirect_policy = if is_provider_catalog(&provider_info)
            // Reject redirects for exported gateway tokens and explicitly forwarded OpenAI
            // credentials so a custom auth header can't travel beyond the configured gateway.
            || provider_info
                .gateway_oauth
                .as_ref()
                .is_some_and(GatewayOAuthConfig::rejects_redirects)
            || provider_info.adapter == ModelProviderAdapter::ClaudeSubscription
        {
            ClientRedirectPolicy::Reject
        } else {
            ClientRedirectPolicy::Default
        };
        Self {
            runtime_auth: None,
            credential_guard: None,
            provider_info,
            auth_manager,
            gateway_auth_manager,
            anthropic_auth_context,
            transport_builder: Arc::new(RouteAwareModelsTransportBuilder { redirect_policy }),
        }
    }

    /// Use the same runtime owner as the harness's model sessions.
    pub(crate) fn with_runtime_auth(
        mut self,
        runtime_auth: Option<(Arc<RuntimeAuthManager>, RuntimeAuthMode)>,
    ) -> Self {
        self.runtime_auth = runtime_auth;
        self
    }

    async fn auth(&self) -> Option<CodexAuth> {
        let auth_manager = self.auth_manager.clone()?;
        // Catalog startup has its own deadline. Let rotating credentials finish
        // saving even when that caller stops waiting.
        match tokio::spawn(async move { auth_manager.auth().await }).await {
            Ok(auth) => auth,
            Err(error) => {
                tracing::warn!(?error, "model catalog authentication task failed");
                None
            }
        }
    }

    fn is_default_openai_route(&self) -> bool {
        let info = &self.provider_info;
        info.is_openai()
            && info.base_url.as_deref().is_none_or(|base_url| {
                url::Url::parse(base_url)
                    .is_ok_and(|url| url.as_str().trim_end_matches('/') == CHATGPT_CODEX_BASE_URL)
            })
    }

    async fn uses_codex_backend(&self) -> bool {
        self.auth()
            .await
            .as_ref()
            .is_some_and(CodexAuth::uses_codex_backend)
    }

    async fn list_models(
        &self,
        client_version: &str,
        http_client_factory: HttpClientFactory,
    ) -> CoreResult<ModelsEndpointResponse> {
        timeout(
            MODELS_REFRESH_TIMEOUT,
            self.fetch_models(client_version, http_client_factory),
        )
        .await
        .map_err(|_| CodexErr::RequestTimeout)?
    }

    async fn fetch_models(
        &self,
        client_version: &str,
        http_client_factory: HttpClientFactory,
    ) -> CoreResult<ModelsEndpointResponse> {
        let (credentials, guard) = self.admit_catalog_credentials().await?;
        let resolved = resolve_request_auth(
            self.provider_info.clone(),
            credentials,
            self.runtime_auth.clone(),
            /*scope*/ None,
            self.provider_info
                .model_catalog_url
                .as_deref()
                .map(String::as_str)
                .or(self.provider_info.base_url.as_deref())
                .map(str::to_owned),
            guard,
        )
        .await?;
        let auth = resolved.credential.clone();
        if self.provider_info.adapter == ModelProviderAdapter::ClaudeSubscription
            && let Some(Err(message)) = &self.anthropic_auth_context
        {
            return Err(CodexErr::InvalidRequest(message.clone()));
        }
        let metric_auth_mode =
            if self.provider_info.adapter == ModelProviderAdapter::ClaudeSubscription {
                "anthropic_subscription"
            } else if self.has_provider_api_key()
                || auth.as_ref().is_some_and(CodexAuth::is_api_key_auth)
            {
                "api_key"
            } else if auth.is_some() {
                "chatgpt"
            } else {
                "none"
            };
        let _timer = codex_otel::start_global_timer(
            "codex.remote_models.fetch_update.duration_ms",
            &[("auth_mode", metric_auth_mode)],
        );
        let identity = if self.provider_info.adapter == ModelProviderAdapter::ClaudeSubscription {
            self.identity().ok_or_else(|| {
                CodexErr::InvalidRequest(
                    "select an Anthropic subscription account before listing models".into(),
                )
            })?
        } else {
            crate::models_identity::identity(&self.provider_info, auth.as_ref())?
        };
        let auth_mode = auth.as_ref().map(CodexAuth::auth_mode);
        let mut api_provider = resolve_api_provider(&self.provider_info, auth.as_ref())?;
        if (auth.as_ref().is_some_and(CodexAuth::is_api_key_auth) || self.has_provider_api_key())
            && self.supports_api_key_models()
            && self.provider_info.base_url.is_none()
            && self.provider_info.model_catalog_url.is_none()
        {
            // Codex metadata is served by the Codex backend, not the public /v1/models API.
            api_provider.base_url = if uses_fedramp_api_key(auth.as_ref(), &self.provider_info)? {
                FEDRAMP_CODEX_BASE_URL
            } else {
                CHATGPT_CODEX_BASE_URL
            }
            .to_string();
        }
        let http_client_factory = resolved
            .bind_http_client_factory(http_client_factory)
            .map_err(|error| map_api_error(error.into()))?
            .with_sensitive_header_protection();
        resolved.validate_headers(&api_provider.headers)?;
        let resolved = compose_auth(
            &self.provider_info,
            self.gateway_auth_manager.as_ref(),
            resolved,
        )
        .await?;
        let mut captured = None;
        let api_auth = if self.provider_info.adapter == ModelProviderAdapter::ClaudeSubscription {
            let native = self
                .anthropic_auth_context
                .as_ref()
                .ok_or_else(|| {
                    CodexErr::InvalidRequest(
                        "Anthropic subscription authentication is unavailable".into(),
                    )
                })?
                .as_ref()
                .map_err(|message| CodexErr::InvalidRequest(message.clone()))?
                .discovery_auth()
                .await?;
            let auth = native.auth();
            captured = Some(native);
            auth
        } else {
            resolved.auth
        };
        let catalog_url = (self.provider_info.adapter != ModelProviderAdapter::ClaudeSubscription)
            .then_some(self.provider_info.model_catalog_url.as_deref())
            .flatten();
        let request_url = match catalog_url {
            Some(catalog_url) => ModelsClient::<ReqwestTransport>::catalog_request_url(
                &api_provider,
                catalog_url,
                client_version,
            )
            .map_err(map_api_error)?,
            None if self.provider_info.adapter == ModelProviderAdapter::ClaudeSubscription => {
                api_provider.build_request(Method::GET, "models").url
            }
            None => ModelsClient::<ReqwestTransport>::request_url(&api_provider, client_version),
        };
        let auth_telemetry = auth_header_telemetry(api_auth.as_ref())
            .map_err(|error| map_api_error(error.into()))?;
        let agent_identity_telemetry = if let Some(CodexAuth::AgentIdentity(auth)) = auth.as_ref() {
            Some(agent_identity_telemetry(auth))
        } else {
            None
        };
        let provider_catalog = is_provider_catalog(&self.provider_info);
        let private_catalog = provider_catalog || captured.is_some();
        let request_telemetry: Arc<dyn RequestTelemetry> = Arc::new(ModelsRequestTelemetry {
            target: catalog_dispatch_target(&request_url),
            include_response_debug: !private_catalog,
            auth_mode: auth_mode.map(|mode| TelemetryAuthMode::from(mode).to_string()),
            auth_header_attached: auth_telemetry.attached,
            auth_header_name: auth_telemetry.name,
            agent_identity_telemetry,
            auth_env: self.auth_env(),
        });
        let map_error = |mut error| {
            if private_catalog
                && let ApiError::Transport(TransportError::Http {
                    url, headers, body, ..
                }) = &mut error
            {
                // Provider diagnostics may echo URL credentials or other secrets.
                *url = None;
                *headers = None;
                *body = None;
            }
            map_api_error(error)
        };
        let (models, etag) = if let Some(captured) = captured {
            let captured = Mutex::new(Arc::new(captured));
            // Pages are fetched one at a time; the lock only swaps the account snapshot and is never held across an await.
            crate::native_claude_catalog::list_models(|cursor| {
                let captured = &captured;
                let request_url = &request_url;
                let api_provider = &api_provider;
                let request_telemetry = &request_telemetry;
                let http_client_factory = &http_client_factory;
                async move {
                    let mut page_auth = Arc::clone(&*captured.lock().await);
                    let mut url =
                        Url::parse(request_url).map_err(|_| ApiError::InvalidRequest {
                            message: "invalid native model URL".into(),
                        })?;
                    url.query_pairs_mut().append_pair("limit", "100");
                    if let Some(cursor) = cursor {
                        url.query_pairs_mut().append_pair("after_id", &cursor);
                    }
                    // Subscription authentication and signed compaction each require their beta.
                    let headers = HeaderMap::from_iter([
                        (
                            HeaderName::from_static("anthropic-version"),
                            HeaderValue::from_static("2023-06-01"),
                        ),
                        (
                            HeaderName::from_static("anthropic-beta"),
                            HeaderValue::from_static("oauth-2025-04-20,compact-2026-09-04"),
                        ),
                    ]);
                    for attempt in 0..2 {
                        let result = timeout(MODELS_REFRESH_TIMEOUT, async {
                            let transport = self
                                .transport_builder
                                .build(http_client_factory.clone(), url.to_string())
                                .await
                                .map_err(|error| {
                                    ApiError::Transport(TransportError::Build(error.to_string()))
                                })?;
                            ModelsClient::new(transport, api_provider.clone(), page_auth.auth())
                                .with_telemetry(Some(Arc::clone(request_telemetry)))
                                .list_models_raw(
                                    url.to_string(),
                                    headers.clone(),
                                    Some(MAX_MODEL_CATALOG_BYTES),
                                )
                                .await
                        })
                        .await
                        .unwrap_or(Err(ApiError::Transport(TransportError::Timeout)));
                        match result {
                            Err(
                                ApiError::Transport(TransportError::Http {
                                    status: StatusCode::UNAUTHORIZED,
                                    ..
                                })
                                | ApiError::Api {
                                    status: StatusCode::UNAUTHORIZED,
                                    ..
                                },
                            ) if attempt == 0 => {
                                page_auth = Arc::new(
                                    page_auth
                                        .refresh_after_rejection()
                                        .await
                                        .map_err(crate::native_claude_catalog::PageError::Auth)?,
                                );
                                *captured.lock().await = Arc::clone(&page_auth);
                            }
                            Ok((body, _)) => {
                                return serde_json::from_slice(&body).map_err(|_| {
                                    ApiError::InvalidRequest {
                                        message: "invalid native Anthropic model catalogue".into(),
                                    }
                                    .into()
                                });
                            }
                            Err(error) => return Err(error.into()),
                        }
                    }
                    unreachable!()
                }
            })
            .await
            .map_err(|error: crate::native_claude_catalog::PageError| error.into_core(map_error))?
        } else {
            timeout(MODELS_REFRESH_TIMEOUT, async {
                let transport = self
                    .transport_builder
                    .build(http_client_factory, request_url.clone())
                    .await?;
                let client = ModelsClient::new(transport, api_provider, api_auth)
                    .with_telemetry(Some(request_telemetry));
                client
                    .list_models(
                        request_url,
                        HeaderMap::new(),
                        (provider_catalog && catalog_url.is_none())
                            .then_some(MAX_MODEL_CATALOG_BYTES),
                    )
                    .await
                    .map_err(map_error)
            })
            .await
            .map_err(|_| CodexErr::RequestTimeout)??
        };
        if provider_catalog {
            let mut slugs = HashSet::new();
            if models
                .iter()
                .any(|model| model.slug.trim().is_empty() || !slugs.insert(&model.slug))
            {
                return Err(CodexErr::InvalidRequest(
                    "model catalog must contain unique, non-empty model slugs".to_string(),
                ));
            }
        }
        Ok(ModelsEndpointResponse {
            models,
            etag,
            identity,
        })
    }

    fn auth_env(&self) -> AuthEnvTelemetry {
        let codex_api_key_env_enabled = self
            .auth_manager
            .as_ref()
            .is_some_and(|auth_manager| auth_manager.codex_api_key_env_enabled());
        collect_auth_env_telemetry(&self.provider_info, codex_api_key_env_enabled)
    }
}

impl ModelsEndpointClient for OpenAiModelsEndpoint {
    fn model_info_normalizer(
        &self,
    ) -> fn(ModelInfo, codex_models_manager::ModelOrigin) -> ModelInfo {
        match self.provider_info.adapter {
            ModelProviderAdapter::OpenaiCompatible
                if self.provider_info.uses_stock_openai_catalog() =>
            {
                crate::catalog_question_guidance::normalize_model_info
            }
            ModelProviderAdapter::OpenaiCompatible | ModelProviderAdapter::OpenRouter => {
                |model, _origin| model
            }
            ModelProviderAdapter::ClaudeSubscription => crate::claude_catalog::normalize_model_info,
        }
    }

    fn fallback_models(&self) -> Vec<ModelInfo> {
        match self.provider_info.adapter {
            ModelProviderAdapter::OpenaiCompatible => {
                codex_models_manager::bundled_models_response()
                    .map(|catalog| catalog.models)
                    .unwrap_or_default()
            }
            ModelProviderAdapter::ClaudeSubscription | ModelProviderAdapter::OpenRouter => {
                Vec::new()
            }
        }
    }

    fn for_originator(
        &self,
        originator: ModelCatalogOriginator,
    ) -> Option<Arc<dyn ModelsEndpointClient>> {
        if self.provider_info.adapter.speaks_anthropic_messages() {
            return None;
        }
        let mut provider_info = self.provider_info.clone();
        let headers = provider_info.http_headers.get_or_insert_default();
        headers.retain(|name, _| !name.eq_ignore_ascii_case("originator"));
        headers.insert("originator".to_string(), originator.as_str().into());
        if let Some(headers) = &mut provider_info.env_http_headers {
            headers.retain(|name, _| !name.eq_ignore_ascii_case("originator"));
        }
        Some(Arc::new(Self {
            provider_info,
            auth_manager: self.auth_manager.clone(),
            gateway_auth_manager: self.gateway_auth_manager.clone(),
            anthropic_auth_context: self.anthropic_auth_context.clone(),
            runtime_auth: self.runtime_auth.clone(),
            credential_guard: self.credential_guard.clone(),
            transport_builder: Arc::clone(&self.transport_builder),
        }))
    }

    fn bundled_model_auth(&self) -> Option<AuthMode> {
        if !self.is_default_openai_route() {
            return None;
        }
        if self.has_provider_api_key() {
            return Some(AuthMode::ApiKey);
        }
        if !crate::provider_uses_first_party_auth_path(&self.provider_info) {
            return None;
        }
        self.auth_manager.as_deref()?.get_api_auth_mode()
    }

    fn supports_tool_search_fallback(&self) -> bool {
        let info = &self.provider_info;
        if !crate::provider_uses_first_party_auth_path(info)
            || !self
                .auth_manager
                .as_deref()
                .is_some_and(AuthManager::current_auth_uses_codex_backend)
        {
            return false;
        }
        if info
            .capabilities
            .is_some_and(|caps| caps.tool_search_fallback)
        {
            return true;
        }

        self.is_default_openai_route()
    }

    fn supports_api_key_models(&self) -> bool {
        is_provider_catalog(&self.provider_info)
            || (self.provider_info.is_openai() && self.provider_info.base_url.is_none())
    }

    fn supports_unauthenticated_catalog(&self) -> bool {
        // Subscription auth is captured above; this bypasses only the manager's
        // unrelated OpenAI-login precondition, not native authentication.
        self.provider_info.adapter == ModelProviderAdapter::ClaudeSubscription
    }

    fn has_provider_api_key(&self) -> bool {
        self.provider_info.adapter != ModelProviderAdapter::ClaudeSubscription
            && (self.provider_info.env_key.is_some()
                || self.provider_info.experimental_bearer_token.is_some())
    }

    fn supports_gateway_catalog(&self) -> bool {
        supports_gateway_catalog(&self.provider_info)
    }

    fn uses_api_key_auth(&self, login: Option<AuthMode>) -> bool {
        self.has_provider_api_key()
            || (login == Some(AuthMode::ApiKey)
                && (!self.supports_gateway_catalog() || self.provider_info.requires_openai_auth))
    }

    fn identity(&self) -> Option<String> {
        let auth = self
            .auth_manager
            .as_ref()
            .and_then(|manager| manager.auth_cached());
        let provider_identity =
            crate::models_identity::identity(&self.provider_info, auth.as_ref()).ok()?;
        if self.provider_info.adapter == ModelProviderAdapter::ClaudeSubscription {
            let context = self.anthropic_auth_context.as_ref()?.as_ref().ok()?;
            Some(format!(
                "anthropic:{}:{provider_identity}",
                context.discovery_account_id()?
            ))
        } else {
            Some(provider_identity)
        }
    }

    fn has_command_auth(&self) -> bool {
        self.provider_info.has_command_auth()
    }

    fn uses_codex_backend(&self) -> ModelsEndpointFuture<'_, bool> {
        Box::pin(OpenAiModelsEndpoint::uses_codex_backend(self))
    }

    fn list_models<'a>(
        &'a self,
        client_version: &'a str,
        http_client_factory: HttpClientFactory,
    ) -> ModelsEndpointFuture<'a, CoreResult<ModelsEndpointResponse>> {
        Box::pin(OpenAiModelsEndpoint::list_models(
            self,
            client_version,
            http_client_factory,
        ))
    }
}

type ModelsTransportFuture<'a> =
    Pin<Box<dyn Future<Output = std::io::Result<ReqwestTransport>> + Send + 'a>>;

/// Builds the concrete transport selected for one models request.
///
/// Implementations must honor the supplied request-time client factory and exact request URL.
trait ModelsTransportBuilder: fmt::Debug + Send + Sync {
    fn build(
        &self,
        http_client_factory: HttpClientFactory,
        request_url: String,
    ) -> ModelsTransportFuture<'_>;
}

#[derive(Debug)]
struct RouteAwareModelsTransportBuilder {
    redirect_policy: ClientRedirectPolicy,
}

impl ModelsTransportBuilder for RouteAwareModelsTransportBuilder {
    fn build(
        &self,
        http_client_factory: HttpClientFactory,
        request_url: String,
    ) -> ModelsTransportFuture<'_> {
        let redirect_policy = self.redirect_policy;
        Box::pin(async move {
            let client = create_client_for_route_async(
                http_client_factory,
                request_url,
                ClientRouteClass::Api,
                redirect_policy,
            )
            .await?;
            let client = match redirect_policy {
                ClientRedirectPolicy::Default => client,
                ClientRedirectPolicy::Reject => client.without_request_logging(),
            };
            Ok(ReqwestTransport::from_http_client(client))
        })
    }
}

#[derive(Clone)]
struct ModelsRequestTelemetry {
    target: &'static str,
    include_response_debug: bool,
    auth_mode: Option<String>,
    auth_header_attached: bool,
    auth_header_name: Option<&'static str>,
    agent_identity_telemetry: Option<AgentIdentityTelemetry>,
    auth_env: AuthEnvTelemetry,
}

impl RequestTelemetry for ModelsRequestTelemetry {
    fn on_dispatch(&self) {
        if let Some(metrics) = codex_otel::global() {
            let _ = metrics.counter(
                "codex.remote_models.http_get_attempt",
                /*inc*/ 1,
                &[
                    ("purpose", CatalogLookupPurpose::current().as_str()),
                    ("catalog_target", self.target),
                ],
            );
        }
    }

    fn on_request(
        &self,
        attempt: u64,
        status: Option<http::StatusCode>,
        error: Option<&TransportError>,
        duration: Duration,
    ) {
        let success = status.is_some_and(|code| code.is_success()) && error.is_none();
        let error_message = error.map(telemetry_transport_error_message);
        let response_debug = error
            .filter(|_| self.include_response_debug)
            .map(extract_response_debug_context)
            .unwrap_or_default();
        let status = status.map(|status| status.as_u16());
        tracing::event!(
            target: "codex_otel.log_only",
            tracing::Level::INFO,
            event.name = "codex.api_request",
            duration_ms = %duration.as_millis(),
            http.response.status_code = status,
            success = success,
            error.message = error_message.as_deref(),
            attempt = attempt,
            endpoint = MODELS_ENDPOINT,
            auth.header_attached = self.auth_header_attached,
            auth.header_name = self.auth_header_name,
            auth.env_openai_api_key_present = self.auth_env.openai_api_key_env_present,
            auth.env_codex_api_key_present = self.auth_env.codex_api_key_env_present,
            auth.env_codex_api_key_enabled = self.auth_env.codex_api_key_env_enabled,
            auth.env_provider_key_name = self.auth_env.provider_env_key_name.as_deref(),
            auth.env_provider_key_present = self.auth_env.provider_env_key_present,
            auth.env_refresh_token_url_override_present = self.auth_env.refresh_token_url_override_present,
            auth.request_id = response_debug.request_id.as_deref(),
            auth.cf_ray = response_debug.cf_ray.as_deref(),
            auth.error = response_debug.auth_error.as_deref(),
            auth.error_code = response_debug.auth_error_code.as_deref(),
            auth.mode = self.auth_mode.as_deref(),
            auth.agent_id = self.agent_identity_telemetry.as_ref().map(|metadata| metadata.agent_id.as_str()),
            auth.task_id = self.agent_identity_telemetry.as_ref().map(|metadata| metadata.task_id.as_str()),
        );
        tracing::event!(
            target: "codex_otel.trace_safe",
            tracing::Level::INFO,
            event.name = "codex.api_request",
            duration_ms = %duration.as_millis(),
            http.response.status_code = status,
            success = success,
            error.message = error_message.as_deref(),
            attempt = attempt,
            endpoint = MODELS_ENDPOINT,
            auth.header_attached = self.auth_header_attached,
            auth.header_name = self.auth_header_name,
            auth.env_openai_api_key_present = self.auth_env.openai_api_key_env_present,
            auth.env_codex_api_key_present = self.auth_env.codex_api_key_env_present,
            auth.env_codex_api_key_enabled = self.auth_env.codex_api_key_env_enabled,
            auth.env_provider_key_name = self.auth_env.provider_env_key_name.as_deref(),
            auth.env_provider_key_present = self.auth_env.provider_env_key_present,
            auth.env_refresh_token_url_override_present = self.auth_env.refresh_token_url_override_present,
            auth.request_id = response_debug.request_id.as_deref(),
            auth.cf_ray = response_debug.cf_ray.as_deref(),
            auth.error = response_debug.auth_error.as_deref(),
            auth.error_code = response_debug.auth_error_code.as_deref(),
            auth.mode = self.auth_mode.as_deref(),
            auth.agent_id = self.agent_identity_telemetry.as_ref().map(|metadata| metadata.agent_id.as_str()),
            auth.task_id = self.agent_identity_telemetry.as_ref().map(|metadata| metadata.task_id.as_str()),
        );
        emit_feedback_request_tags_with_auth_env(
            &FeedbackRequestTags {
                endpoint: MODELS_ENDPOINT,
                auth_header_attached: self.auth_header_attached,
                auth_header_name: self.auth_header_name,
                auth_mode: self.auth_mode.as_deref(),
                auth_retry_after_unauthorized: None,
                auth_recovery_mode: None,
                auth_recovery_phase: None,
                auth_connection_reused: None,
                auth_request_id: response_debug.request_id.as_deref(),
                auth_cf_ray: response_debug.cf_ray.as_deref(),
                auth_error: response_debug.auth_error.as_deref(),
                auth_error_code: response_debug.auth_error_code.as_deref(),
                auth_recovery_followup_success: None,
                auth_recovery_followup_status: None,
            },
            &self.auth_env,
        );
    }
}

#[cfg(test)]
#[path = "models_endpoint_timeout_tests.rs"]
mod timeout_tests;

#[cfg(test)]
#[path = "models_originator_tests.rs"]
mod originator_tests;

#[cfg(test)]
#[path = "models_endpoint_fork_tests.rs"]
mod fork_tests;

#[cfg(test)]
#[path = "models_endpoint_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "models_endpoint_runtime_auth_tests.rs"]
mod runtime_auth_tests;

#[cfg(test)]
#[path = "models_endpoint_refresh_tests.rs"]
mod refresh_tests;
