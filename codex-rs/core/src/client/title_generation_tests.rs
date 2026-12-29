use super::THREAD_TITLE_MODEL;
use super::TitlePurpose;
use super::farm_title_prompt;
use super::thread_title_prompt;
use crate::CodexAppsToolsCache;
use crate::StartThreadOptions;
use crate::ThreadManager;
use crate::ThreadStoreBuilder;
use crate::build_startup_models;
use crate::config::test_config;
use crate::passthrough_image_store;
use crate::test_support::EmptyUserInstructionsProvider;
use anyhow::Context;
use codex_exec_server::EnvironmentManager;
use codex_extension_api::empty_extension_registry;
use codex_http_client::DestinationPolicy;
use codex_http_client::HttpClientFactory;
use codex_http_client::NetworkPolicyController;
use codex_http_client::OutboundProxyPolicy;
use codex_login::AuthCredentialsStoreMode;
use codex_login::AuthKeyringBackendKind;
use codex_login::AuthManager;
use codex_login::AuthRouteConfig;
use codex_model_provider_info::ModelProviderAdapter;
use codex_model_provider_info::ModelProviderInfo;
use codex_model_provider_info::OPENAI_PROVIDER_ID;
use codex_model_provider_info::OPENROUTER_PROVIDER_ID;
use codex_models_manager::manager::ModelCatalogSettings;
use codex_protocol::openrouter::OpenRouterTransport;
use codex_protocol::protocol::SessionSource;
use codex_utils_absolute_path::AbsolutePathBuf;
use core_test_support::mock_server;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::sse;
use core_test_support::responses::sse_response;
use core_test_support::skip_if_no_network;
use serde_json::Value;
use serde_json::json;
use std::collections::BTreeSet;
use std::sync::Arc;
use tempfile::TempDir;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::method;
use wiremock::matchers::path;

#[test_case::test_case(TitlePurpose::Thread; "thread")]
#[test_case::test_case(TitlePurpose::Farm; "farm")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn automatic_title_borrows_only_personal_luna_for_openrouter_batch(
    purpose: TitlePurpose,
) -> anyhow::Result<()> {
    skip_if_no_network!(Ok(()));
    let offline = crate::chatgpt_delegate::offline_twin().await?;
    let chatgpt = MockServer::start().await;
    let openrouter = MockServer::start().await;
    mock_server::run(&[&chatgpt, &openrouter], Box::pin(async {
        let home = Arc::new(TempDir::new()?);
        // Distinct controllers model the daemon's managed conversation and personal login.
        let caller = NetworkPolicyController::default();
        let personal = NetworkPolicyController::default();
        for controller in [&caller, &personal] {
            assert!(controller.publish(controller.policy().revision(), DestinationPolicy::Unrestricted));
        }
        let caller_policy = caller.policy().restrict_to_endpoints(
            [
                format!(
                    "{}/v1/models?client_version={}",
                    chatgpt.uri(),
                    codex_models_manager::client_version_to_whole()
                )
                .parse()?,
                format!("{}/v1/responses", chatgpt.uri()).parse()?,
            ]
            .into(),
        );
        let personal_policy = personal.policy().restrict_to_policy_endpoints(&caller_policy);
        let auth_file = home.path().join("auth.json");
        std::fs::write(
            &auth_file,
            serde_json::to_vec(&json!({
                "auth_mode":"chatgpt",
                "tokens":{
                    "id_token":"e30.eyJodHRwczovL2FwaS5vcGVuYWkuY29tL2F1dGgiOnsiY2hhdGdwdF9wbGFuX3R5cGUiOiJwbHVzIn19.signature",
                    "access_token":"title-chatgpt-token",
                    "refresh_token":"title-refresh-token",
                    "account_id":"title-chatgpt-account"
                },
                "last_refresh":chrono::Utc::now()
            }))?,
        )?;
        let factory = HttpClientFactory::new(OutboundProxyPolicy::ReqwestDefault);
        let auth = AuthManager::shared(
            home.path().to_path_buf(),
            /*enable_codex_api_key_env*/ false,
            AuthCredentialsStoreMode::File,
            /*forced_chatgpt_workspace_id*/ None,
            /*chatgpt_base_url*/ None,
            AuthKeyringBackendKind::default(),
            AuthRouteConfig::from_http_client_factory(
                factory.clone().with_network_policy(caller_policy.clone()),
            )
            .with_local_bootstrap_factory(factory.with_network_policy(personal_policy)),
        )
        .await;
        let mut catalog = codex_models_manager::bundled_models_response()?;
        catalog.models.retain(|model| model.slug == THREAD_TITLE_MODEL);
        assert_eq!(catalog.models.len(), 1);
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(200).set_body_json(catalog))
            .mount(&chatgpt)
            .await;
        Mock::given(method("POST"))
            .and(path("/v1/responses"))
            .respond_with(sse_response(sse(vec![
                ev_assistant_message("msg-title", r#"{"title":"Fix the widget"}"#),
                ev_completed("resp-title"),
            ])))
            .expect(u64::from(!offline))
            .mount(&chatgpt)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&openrouter)
            .await;

        let mut config = Box::pin(test_config()).await;
        config.codex_home = AbsolutePathBuf::try_from(home.path().to_path_buf())?;
        config.cwd = config.codex_home.clone();
        // The same session can start hosted Apps through the execution environment,
        // independently of the provider factory and its endpoint restrictions.
        config.chatgpt_base_url = format!("{}/backend-api", chatgpt.uri());
        config.chatgpt_base_url_is_explicit = true;
        config.application_network_policy = caller_policy;
        config.model_providers.insert(
            OPENAI_PROVIDER_ID.to_owned(),
            ModelProviderInfo::create_openai_provider(Some(format!("{}/v1", chatgpt.uri()))),
        );
        config.model_provider = ModelProviderInfo {
            adapter: ModelProviderAdapter::OpenRouter,
            name: "OpenRouter".to_owned(),
            base_url: Some(format!("{}/v1", openrouter.uri())),
            ..ModelProviderInfo::default()
        };
        config.model_provider_id = OPENROUTER_PROVIDER_ID.to_owned();
        config.model_providers.insert(
            config.model_provider_id.clone(),
            config.model_provider.clone(),
        );
        config.model = Some("openai/gpt-6.1-sol".to_owned());
        config.openrouter_transport = OpenRouterTransport::Batch;
        let manager = ThreadManager::new(
            &config,
            build_startup_models(
                &config,
                auth,
                "title-test-installation".to_owned(),
                Arc::new(ModelCatalogSettings::default()),
            ),
            CodexAppsToolsCache::default(),
            SessionSource::Exec,
            Arc::new(EnvironmentManager::default_for_tests()),
            empty_extension_registry(),
            Arc::new(EmptyUserInstructionsProvider),
            /*analytics_events_client*/ None,
            passthrough_image_store(),
            ThreadStoreBuilder::from_config(&config, /*state_db*/ None).build(),
            /*agent_graph_store*/ None,
            /*attestation_provider*/ None,
            /*external_time_provider*/ None,
        );
        let thread = Box::pin(manager.start_thread(StartThreadOptions::new(config))).await?.thread;
        let text = "Fix the widget that emits duplicate rows";
        let (title, prompt) = match purpose {
            TitlePurpose::Thread => (thread.generate_automatic_title(text).await, thread_title_prompt(text)),
            TitlePurpose::Farm => (thread.generate_farm_title(text).await, farm_title_prompt(text)),
        };
        if offline {
            assert_eq!(title, None);
            thread.shutdown_and_wait().await?;
            assert!(chatgpt.received_requests().await.context("ChatGPT requests")?.is_empty());
            assert!(openrouter.received_requests().await.context("OpenRouter requests")?.is_empty());
            return Ok(());
        }
        anyhow::ensure!(title.as_deref() == Some("Fix the widget"), "wrong title: {title:?}");
        let requests = chatgpt.received_requests().await.context("ChatGPT requests")?;
        let inference = requests
            .iter()
            .find(|request| request.url.path() == "/v1/responses")
            .context("missing title inference request")?;
        assert_eq!(inference.headers["authorization"], "Bearer title-chatgpt-token");
        assert_eq!(inference.headers["chatgpt-account-id"], "title-chatgpt-account");
        let body: Value = inference.body_json()?;
        assert_eq!(body["model"], THREAD_TITLE_MODEL);
        assert_eq!(body["reasoning"]["effort"], "low");
        assert_eq!(body["store"], false);
        assert_eq!(body["tool_choice"], "none");
        assert!(body.get("tools").is_none());
        assert!(body.get("provider").is_none());
        assert!(body.get("service_tier").is_none());
        assert!(body.get("previous_response_id").is_none());
        assert_eq!(body["text"]["format"]["strict"], true);
        assert_eq!(
            body["input"]
                .as_array()
                .context("expected input array")?
                .len(),
            1
        );
        assert_eq!(
            body["input"][0]["content"],
            json!([{"type":"input_text","text":prompt}])
        );

        assert!(caller.publish(caller.policy().revision(), DestinationPolicy::Restricted {
            allowed_hosts: BTreeSet::new(),
        }));
        assert_eq!(Box::pin(thread.sample_title(text, purpose)).await, None);
        assert!(caller.publish(caller.policy().revision(), DestinationPolicy::Unrestricted));
        std::fs::remove_file(auth_file)?;
        assert_eq!(Box::pin(thread.sample_title(text, purpose)).await, None);
        thread.shutdown_and_wait().await?;
        Ok(())
    }))
    .await
}
