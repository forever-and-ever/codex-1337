//! Isolated automatic title inference. The source contributes only the selected route and text.

use super::add_responses_lite_header;
use crate::CapturedProvider;
use crate::CodexThread;
use crate::chatgpt_delegate::borrow_chatgpt;
use crate::chatgpt_delegate::uses_chatgpt_login;
use crate::config::Config;
use crate::thread_title::THREAD_TITLE_MODEL;
use crate::thread_title::farm_title_prompt;
use crate::thread_title::parse_thread_title;
use crate::thread_title::thread_title_output_schema;
use crate::thread_title::thread_title_prompt;
use codex_api::AnthropicCachePolicy;
use codex_api::AnthropicClient;
use codex_api::AnthropicOperation;
use codex_api::AnthropicPrompt;
use codex_api::AnthropicRequestOptions;
use codex_api::AnthropicStreamOptions;
use codex_api::Reasoning;
use codex_api::ReqwestTransport;
use codex_api::ResponseEvent;
use codex_api::ResponseStream;
use codex_api::ResponsesApiRequest;
use codex_api::ResponsesClient;
use codex_api::ResponsesOptions;
use codex_api::create_text_param_for_request;
use codex_api::encode_anthropic_request;
use codex_http_client::ClientRouteClass;
use codex_http_client::HttpClientFactory;
use codex_http_client::disclosure;
use codex_http_client::disclosure::Channel;
use codex_http_client::is_allowed_chatgpt_host;
use codex_http_client::is_openai_api_url;
use codex_login::CodexAuth;
use codex_login::default_client::ClientRedirectPolicy;
use codex_login::default_client::create_client_for_route;
use codex_model_provider::WorkspaceRoutingContext;
use codex_model_provider::resolve_model_client_request;
use codex_model_provider_info::ModelProviderAdapter;
use codex_model_provider_info::ModelProviderInfo;
use codex_model_provider_info::OPENAI_PROVIDER_ID;
use codex_models_manager::manager::RefreshStrategy;
use codex_models_manager::manager::SharedModelsManager;
use codex_protocol::RequestCountry;
use codex_protocol::ResponseItemId;
use codex_protocol::ThreadId;
use codex_protocol::account::PlanType;
use codex_protocol::auth::AuthMode;
use codex_protocol::models::ContentItem;
use codex_protocol::models::MessagePhase;
use codex_protocol::models::ResponseInputItem;
use codex_protocol::models::ResponseItem;
use codex_protocol::models::input_text;
use codex_protocol::openai_models::ModelInfo;
use codex_protocol::openai_models::ModelOrigin;
use codex_protocol::openai_models::ModelVisibility;
use codex_protocol::openai_models::ReasoningEffort;
use futures::StreamExt;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Duration;
use url::Url;
use uuid::Uuid;

const TITLE_DEADLINE: Duration = Duration::from_secs(15);
const FARM_NAME_DEADLINE: Duration = Duration::from_secs(2);
const TITLE_OUTPUT_MAX_BYTES: usize = 4096;
const CLAUDE_TITLE_OUTPUT_TOKENS: u32 = 256;

#[derive(Clone, Copy)]
enum TitlePurpose {
    Thread,
    Farm,
}

#[derive(Clone, Copy)]
enum ChatgptAuthority {
    Native,
    BorrowedPersonal,
}

impl ChatgptAuthority {
    fn admits(self, auth: Option<&CodexAuth>) -> bool {
        let Some(auth) = auth.filter(|auth| auth.is_chatgpt_auth()) else {
            return false;
        };
        match self {
            Self::Native => true,
            Self::BorrowedPersonal => {
                auth.api_auth_mode() == AuthMode::Chatgpt
                    && matches!(
                        auth.account_plan_type(),
                        Some(
                            PlanType::Free
                                | PlanType::Go
                                | PlanType::Plus
                                | PlanType::Pro
                                | PlanType::ProLite
                                | PlanType::ProMax
                        )
                    )
            }
        }
    }
}

impl CodexThread {
    /// Sample a title from supplied text only. The caller owns persistence and excerpt fallback.
    pub async fn generate_automatic_title(&self, source_text: &str) -> Option<String> {
        if source_text.trim().is_empty() {
            return None;
        }
        tokio::time::timeout(
            TITLE_DEADLINE,
            Box::pin(self.sample_title(source_text, TitlePurpose::Thread)),
        )
        .await
        .ok()?
    }

    pub(crate) async fn generate_farm_title(&self, source_text: &str) -> Option<String> {
        tokio::time::timeout(
            FARM_NAME_DEADLINE,
            Box::pin(self.sample_title(source_text, TitlePurpose::Farm)),
        )
        .await
        .ok()?
    }

    async fn sample_title(&self, source_text: &str, purpose: TitlePurpose) -> Option<String> {
        let session = &self.session;
        let config = session.get_config().await;
        if !disclosure::allows(Channel::ChatgptTitle) && !disclosure::allows(Channel::ClaudeTitle) {
            return None;
        }
        let caller = config
            .http_client_factory()
            .with_sensitive_header_protection();
        let prompt = match purpose {
            TitlePurpose::Thread => thread_title_prompt(source_text),
            TitlePurpose::Farm => farm_title_prompt(source_text),
        };
        let mut input: ResponseItem = ResponseInputItem::Message {
            role: "user".to_owned(),
            content: vec![input_text(prompt)],
            phase: None,
        }
        .into();
        input.set_id(Some(ResponseItemId::with_suffix("msg", Uuid::now_v7())));

        match config.model_provider.adapter {
            ModelProviderAdapter::OpenaiCompatible
                if disclosure::allows(Channel::ChatgptTitle)
                    && config.model_provider_id == OPENAI_PROVIDER_ID
                    && title_chatgpt_provider(&config.model_provider) =>
            {
                let credentials = self.capture_provider().await.ok()?;
                if ChatgptAuthority::Native.admits(credentials.request_auth().await.ok()?.as_ref())
                {
                    let manager = credentials.models_manager(&config).ok()?;
                    let model = match admitted_luna(&manager, &config).await {
                        Some(model) => model,
                        None if matches!(purpose, TitlePurpose::Thread) => {
                            session.selected_model_info().await
                        }
                        None => return None,
                    };
                    let routing = session
                        .services
                        .thread_extension_data
                        .get::<WorkspaceRoutingContext>();
                    let snapshot = self.config_snapshot().await;
                    return sample_chatgpt(
                        &credentials,
                        ChatgptAuthority::Native,
                        &model,
                        input,
                        &caller,
                        routing.as_deref(),
                        snapshot.request_country,
                    )
                    .await;
                }
            }
            ModelProviderAdapter::ClaudeSubscription
                if matches!(purpose, TitlePurpose::Thread)
                    && disclosure::allows(Channel::ClaudeTitle) =>
            {
                let model = session.selected_model_info().await;
                if model
                    .anthropic
                    .as_ref()
                    .is_some_and(|capabilities| capabilities.supports_structured_outputs)
                {
                    let credentials = self.capture_provider().await.ok()?;
                    return sample_claude(&credentials, &model, input, &caller).await;
                }
            }
            ModelProviderAdapter::OpenRouter
            | ModelProviderAdapter::OpenaiCompatible
            | ModelProviderAdapter::ClaudeSubscription => {}
        }

        // Resolve the payer before discovering models. The borrowed account can rotate its
        // own token, but removal or replacement cannot retarget the title to another payer.
        if !disclosure::allows(Channel::ChatgptTitle) {
            return None;
        }
        let delegate = config.model_providers.get(OPENAI_PROVIDER_ID)?;
        if !title_chatgpt_provider(delegate) {
            return None;
        }
        let borrowed = Box::pin(borrow_chatgpt(session, &config)).await.ok()?;
        let authority = ChatgptAuthority::BorrowedPersonal;
        if !authority.admits(borrowed.captured.request_auth().await.ok()?.as_ref()) {
            return None;
        }
        let model = admitted_luna(&borrowed.manager, &borrowed.config).await?;
        let snapshot = self.config_snapshot().await;
        sample_chatgpt(
            &borrowed.captured,
            authority,
            &model,
            input,
            &caller,
            /*routing*/ None,
            snapshot.request_country,
        )
        .await
    }
}

fn trusted_chatgpt_destination(destination: &str) -> bool {
    let Ok(url) = Url::parse(destination) else {
        return false;
    };
    #[cfg(test)]
    if matches!(url.host(), Some(url::Host::Ipv4(address)) if address.is_loopback()) {
        return true;
    }
    is_openai_api_url(destination) && url.host_str().is_some_and(is_allowed_chatgpt_host)
}

fn title_chatgpt_provider(provider: &ModelProviderInfo) -> bool {
    uses_chatgpt_login(provider)
        && provider.gateway_oauth.is_none()
        && provider
            .base_url
            .as_deref()
            .is_none_or(trusted_chatgpt_destination)
        && provider
            .model_catalog_url
            .as_deref()
            .is_none_or(|destination| trusted_chatgpt_destination(destination))
}

async fn admitted_luna(manager: &SharedModelsManager, config: &Config) -> Option<Arc<ModelInfo>> {
    manager
        .model_catalog_with_origins(
            RefreshStrategy::OnlineIfUncached,
            config.http_client_factory(),
        )
        .await
        .into_iter()
        .find(|entry| {
            entry.origin == ModelOrigin::Provider
                && entry.slug == THREAD_TITLE_MODEL
                && entry.visibility != ModelVisibility::None
                && entry
                    .supported_reasoning_levels
                    .iter()
                    .any(|preset| preset.effort == ReasoningEffort::Low)
        })
        .map(|entry| entry.model)
}

async fn sample_chatgpt(
    credentials: &CapturedProvider,
    authority: ChatgptAuthority,
    model: &ModelInfo,
    input: ResponseItem,
    caller: &HttpClientFactory,
    routing: Option<&WorkspaceRoutingContext>,
    request_country: RequestCountry,
) -> Option<String> {
    let mut setup = resolve_model_client_request(
        &***credentials.provider(),
        /*scope*/ None,
        routing,
        caller.clone(),
    )
    .await
    .ok()?;
    if !authority.admits(setup.auth.as_ref()) {
        return None;
    }
    let endpoint = setup.api_provider.url_for_path("/responses");
    if !trusted_chatgpt_destination(&endpoint) {
        return None;
    }
    // Credential resolution may substitute the account's independent live controller.
    // Keep the caller's permit live separately until the content-bearing operation ends.
    let permit = caller
        .network_policy()
        .acquire(&Url::parse(&endpoint).ok()?)
        .ok()?;
    let transport = ReqwestTransport::from_http_client(
        create_client_for_route(
            &setup.http_client_factory.with_sensitive_header_protection(),
            &endpoint,
            ClientRouteClass::Api,
            ClientRedirectPolicy::Reject,
        )
        .ok()?,
    );
    setup.api_provider.retry.max_attempts = 0;
    let client = ResponsesClient::new(transport, setup.api_provider, setup.api_auth);

    let reasoning = if model.slug == THREAD_TITLE_MODEL {
        Some(Reasoning {
            effort: Some(ReasoningEffort::Low),
            summary: None,
            context: None,
        })
    } else {
        None
    };
    let request = ResponsesApiRequest {
        model: model.slug.clone(),
        stream: true,
        service_tier: None,
        openrouter: None,
        input: vec![input],
        tools: None,
        tool_choice: "none".to_owned(),
        parallel_tool_calls: false,
        reasoning,
        store: false,
        stream_options: None,
        include: Vec::new(),
        prompt_cache_key: None,
        prompt_cache_options: None,
        text: create_text_param_for_request(None, &Some(thread_title_output_schema()), true),
        client_metadata: None,
        access_programs: None,
        request_country,
    };
    let id = ThreadId::new().to_string();
    let mut options = ResponsesOptions {
        session_id: Some(id.clone()),
        thread_id: Some(id),
        ..Default::default()
    };
    add_responses_lite_header(&mut options.extra_headers, model.use_responses_lite);
    credentials.validate().ok()?;
    if setup.auth_owner.is_some_and(|owner| !owner.is_current()) {
        return None;
    }
    permit
        .run(async {
            #[expect(
                clippy::disallowed_methods,
                reason = "Title only; no conversation input"
            )]
            let stream = Box::pin(client.stream_request(request, options))
                .await
                .ok()?;
            collect_title(stream).await
        })
        .await
        .ok()?
}

async fn sample_claude(
    credentials: &CapturedProvider,
    model: &ModelInfo,
    input: ResponseItem,
    caller: &HttpClientFactory,
) -> Option<String> {
    let provider = credentials.provider();
    let capabilities = model.anthropic.as_ref()?;
    let context = provider.anthropic_auth_context().ok()??;
    let auth = context.discovery_auth().await.ok()?;
    let setup = provider.api_provider().await.ok()?;
    let transport = ReqwestTransport::from_http_client(
        create_client_for_route(
            caller,
            &setup.url_for_path("/messages"),
            ClientRouteClass::Api,
            ClientRedirectPolicy::Reject,
        )
        .ok()?,
    );
    let effort = model
        .supported_reasoning_levels
        .iter()
        .find(|preset| preset.effort == ReasoningEffort::None)
        .map(|preset| &preset.effort);
    let client = AnthropicClient::new(transport, setup, auth.auth());
    let request = encode_anthropic_request(
        &AnthropicPrompt {
            input: &[input],
            instructions: "",
            tools: &Arc::default(),
            parallel_tool_calls: false,
            output_schema: Some(&thread_title_output_schema()),
        },
        &AnthropicRequestOptions {
            model,
            reasoning_effort: effort,
            max_output_tokens: capabilities
                .max_output_tokens
                .min(NonZeroU32::new(CLAUDE_TITLE_OUTPUT_TOKENS)?),
            cache: AnthropicCachePolicy::Disabled,
            operation: AnthropicOperation::Inference,
        },
    )
    .ok()?;
    #[expect(
        clippy::disallowed_methods,
        reason = "Title only; no conversation input"
    )]
    let stream = client
        .stream_request(request, AnthropicStreamOptions::default())
        .await
        .ok()?;
    collect_title(stream).await
}

async fn collect_title(mut stream: ResponseStream) -> Option<String> {
    let mut output = String::new();
    while let Some(event) = stream.next().await {
        match event.ok()? {
            ResponseEvent::OutputItemDone(ResponseItem::Message {
                role,
                content,
                phase,
                ..
            }) if role == "assistant" && phase != Some(MessagePhase::Commentary) => {
                for item in content {
                    if let ContentItem::OutputText { text, .. } = item {
                        if output.len() + text.len() > TITLE_OUTPUT_MAX_BYTES {
                            return None;
                        }
                        output.push_str(&text);
                    }
                }
            }
            ResponseEvent::Completed {
                end_turn: Some(false),
                ..
            } => return None,
            ResponseEvent::Completed { .. } => return parse_thread_title(&output),
            _ => {}
        }
    }
    None
}

#[cfg(test)]
#[path = "title_generation_tests.rs"]
mod tests;
