#![allow(clippy::unwrap_used)]

use codex_config::test_support::CloudConfigBundleFixture;
use codex_core::ConfigRefreshOutcome;
use codex_features::Feature;
use codex_protocol::config_types::WebSearchMode;
use codex_protocol::models::PermissionProfile;
use codex_utils_absolute_path::AbsolutePathBuf;
use core_test_support::mock_server;
use core_test_support::responses;
use core_test_support::responses::start_mock_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::test_codex;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use std::sync::Arc;

fn find_web_search_tool(body: &Value) -> &Value {
    body["tools"]
        .as_array()
        .expect("request body should include tools array")
        .iter()
        .find(|tool| tool.get("type").and_then(Value::as_str) == Some("web_search"))
        .expect("tools should include a web_search tool")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn web_search_mode_cached_sets_external_web_access_false() {
    skip_if_no_network!();

    let server = start_mock_server().await;
    let sse = responses::sse(vec![
        responses::ev_response_created("resp-1"),
        responses::ev_completed("resp-1"),
    ]);
    let resp_mock = responses::mount_sse_once(&server, sse).await;

    let mut builder = test_codex().with_model("gpt-5.4").with_config(|config| {
        config
            .web_search_mode
            .set(WebSearchMode::Cached)
            .expect("test web_search_mode should satisfy constraints");
    });
    let test = builder
        .build(&server)
        .await
        .expect("create test Codex conversation");

    test.submit_turn_with_permission_profile(
        "hello cached web search",
        PermissionProfile::read_only(),
    )
    .await
    .expect("submit turn");

    let body = resp_mock.single_request().body_json();
    let tool = find_web_search_tool(&body);
    assert_eq!(
        tool.get("external_web_access").and_then(Value::as_bool),
        Some(false),
        "web_search cached mode should force external_web_access=false"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn web_search_mode_takes_precedence_over_legacy_flags() {
    skip_if_no_network!();

    let server = start_mock_server().await;
    let sse = responses::sse(vec![
        responses::ev_response_created("resp-1"),
        responses::ev_completed("resp-1"),
    ]);
    let resp_mock = responses::mount_sse_once(&server, sse).await;

    let mut builder = test_codex().with_model("gpt-5.4").with_config(|config| {
        config
            .features
            .enable(Feature::WebSearchRequest)
            .expect("test config should allow feature update");
        config
            .web_search_mode
            .set(WebSearchMode::Cached)
            .expect("test web_search_mode should satisfy constraints");
    });
    let test = builder
        .build(&server)
        .await
        .expect("create test Codex conversation");

    test.submit_turn_with_permission_profile(
        "hello cached+live flags",
        PermissionProfile::read_only(),
    )
    .await
    .expect("submit turn");

    let body = resp_mock.single_request().body_json();
    let tool = find_web_search_tool(&body);
    assert_eq!(
        tool.get("external_web_access").and_then(Value::as_bool),
        Some(false),
        "web_search mode should win over legacy web_search_request"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn default_web_search_rollout_respects_permissions_and_survives_refresh() -> anyhow::Result<()>
{
    skip_if_no_network!(Ok(()));

    for (enabled, restricted_tool) in [
        (
            false,
            json!({"type": "web_search", "external_web_access": false}),
        ),
        (
            true,
            json!({
                "type": "web_search",
                "external_web_access": true,
                "indexed_web_access": true,
            }),
        ),
    ] {
        let server = start_mock_server().await;
        let responses = responses::mount_sse_sequence(
            &server,
            vec![
                responses::sse_completed("restricted"),
                responses::sse_completed("full-access"),
                responses::sse_completed("after-refresh"),
            ],
        )
        .await;
        let home = Arc::new(tempfile::TempDir::new()?);
        let config_path = AbsolutePathBuf::from_absolute_path(home.path().join("config.toml"))?;
        std::fs::write(
            &config_path,
            format!("[features]\nweb_search_indexed_default = {enabled}\n"),
        )?;
        let test = test_codex()
            .with_home(home)
            .with_model("gpt-5.4")
            .with_cloud_config_bundle(
                CloudConfigBundleFixture::loader_with_enterprise_requirement(
                    r#"allowed_web_search_modes = ["cached", "indexed", "live"]"#,
                ),
            )
            .build_with_auto_env(&server)
            .await?;

        test.submit_turn_with_permission_profile("restricted", PermissionProfile::read_only())
            .await?;
        test.submit_turn_with_permission_profile("full access", PermissionProfile::Disabled)
            .await?;

        let current_config = test.codex.config().await;
        let mut refreshed_config = current_config.as_ref().clone();
        refreshed_config
            .features
            .set_enabled(Feature::WebSearchIndexedDefault, !enabled)?;
        refreshed_config.web_search_mode.set(if enabled {
            WebSearchMode::Cached
        } else {
            WebSearchMode::Indexed
        })?;
        refreshed_config.config_layer_stack =
            refreshed_config.config_layer_stack.with_user_config(
                &config_path,
                toml::from_str(&format!(
                    "[features]\nweb_search_indexed_default = {}\n",
                    !enabled
                ))?,
            )?;
        assert_eq!(
            test.codex
                .refresh_runtime_config(current_config, refreshed_config)
                .await,
            ConfigRefreshOutcome::Published,
        );
        test.submit_turn_with_permission_profile("after refresh", PermissionProfile::read_only())
            .await?;

        let requests = responses.requests();
        let tools: Vec<_> = requests
            .iter()
            .map(|request| find_web_search_tool(&request.body_json()).clone())
            .collect();
        assert_eq!(
            tools,
            vec![
                restricted_tool.clone(),
                json!({"type": "web_search", "external_web_access": true}),
                restricted_tool,
            ]
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn web_search_rollout_preserves_explicit_modes_and_full_access_semantics()
-> anyhow::Result<()> {
    skip_if_no_network!(Ok(()));
    for (mode, expected) in [
        ("disabled", None),
        (
            "cached",
            Some(json!({"type": "web_search", "external_web_access": false})),
        ),
        (
            "live",
            Some(json!({"type": "web_search", "external_web_access": true})),
        ),
        (
            "indexed",
            Some(json!({
                "type": "web_search",
                "external_web_access": true,
                "indexed_web_access": true,
            })),
        ),
    ] {
        let server = start_mock_server().await;
        let response = responses::mount_sse_sequence(
            &server,
            vec![
                responses::sse_completed("explicit-restricted"),
                responses::sse_completed("explicit-full-access"),
            ],
        )
        .await;
        let home = Arc::new(tempfile::TempDir::new()?);
        std::fs::write(
            home.path().join("config.toml"),
            format!("web_search = \"{mode}\"\n[features]\nweb_search_indexed_default = true\n",),
        )?;
        let test = test_codex()
            .with_home(home)
            .with_model("gpt-5.4")
            .build_with_auto_env(&server)
            .await?;
        test.submit_turn_with_permission_profile("restricted", PermissionProfile::read_only())
            .await?;
        test.submit_turn_with_permission_profile("full access", PermissionProfile::Disabled)
            .await?;
        let tools: Vec<_> = response
            .requests()
            .iter()
            .map(|request| {
                request.body_json()["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|tool| tool["type"] == "web_search")
                    .cloned()
            })
            .collect();
        let full_access_expected = if mode == "cached" {
            Some(json!({"type": "web_search", "external_web_access": true}))
        } else {
            expected.clone()
        };
        assert_eq!(
            tools,
            vec![expected, full_access_expected],
            "web_search={mode}"
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn default_web_search_rollout_respects_managed_constraints() -> anyhow::Result<()> {
    skip_if_no_network!(Ok(()));
    for (enabled, requested_search_mode, requirements, effective_profile, expect_indexed) in [
        (
            true,
            None,
            "allowed_web_search_modes = [\"cached\", \"indexed\"]",
            PermissionProfile::Disabled,
            true,
        ),
        (
            true,
            None,
            "allowed_web_search_modes = [\"cached\", \"indexed\"]\n[features]\nweb_search_indexed_default = false",
            PermissionProfile::Disabled,
            false,
        ),
        (
            true,
            None,
            "allowed_web_search_modes = [\"cached\"]",
            PermissionProfile::Disabled,
            false,
        ),
        (
            false,
            None,
            "allowed_web_search_modes = [\"indexed\", \"live\"]",
            PermissionProfile::Disabled,
            true,
        ),
        (
            true,
            Some("live"),
            "allowed_web_search_modes = [\"cached\", \"indexed\"]",
            PermissionProfile::Disabled,
            false,
        ),
        (
            true,
            None,
            "allowed_sandbox_modes = [\"read-only\"]",
            PermissionProfile::read_only(),
            true,
        ),
    ] {
        let server = start_mock_server().await;
        let response =
            responses::mount_sse_once(&server, responses::sse_completed("managed")).await;
        let home = Arc::new(tempfile::TempDir::new()?);
        let mut user_config = String::from("sandbox_mode = \"danger-full-access\"\n");
        if let Some(mode) = requested_search_mode {
            user_config.push_str(&format!("web_search = \"{mode}\"\n"));
        }
        user_config.push_str(&format!(
            "[features]\nweb_search_indexed_default = {enabled}\n"
        ));
        std::fs::write(home.path().join("config.toml"), user_config)?;
        let test = test_codex()
            .with_home(home)
            .with_model("gpt-5.4")
            .with_cloud_config_bundle(
                CloudConfigBundleFixture::loader_with_enterprise_requirement(requirements),
            )
            .build_with_auto_env(&server)
            .await?;
        assert_eq!(
            test.codex
                .config()
                .await
                .permissions
                .effective_permission_profile(),
            effective_profile,
        );
        test.submit_text_turn("managed").await?;

        let tool = if expect_indexed {
            json!({
                "type": "web_search",
                "external_web_access": true,
                "indexed_web_access": true,
            })
        } else {
            json!({"type": "web_search", "external_web_access": false})
        };
        assert_eq!(
            find_web_search_tool(&response.single_request().body_json()),
            &tool
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn web_search_tool_config_from_config_toml_is_forwarded_to_request() {
    skip_if_no_network!();

    let server = start_mock_server().await;
    let sse = responses::sse(vec![
        responses::ev_response_created("resp-1"),
        responses::ev_completed("resp-1"),
    ]);
    let resp_mock = responses::mount_sse_once(&server, sse).await;

    let home = Arc::new(tempfile::TempDir::new().expect("create codex home"));
    std::fs::write(
        home.path().join("config.toml"),
        r#"web_search = "live"

[tools.web_search]
context_size = "high"
allowed_domains = ["example.com"]
location = { country = "US", city = "New York", timezone = "America/New_York" }
"#,
    )
    .expect("write config.toml");

    let mut builder = test_codex().with_model("gpt-5.2").with_home(home);
    let test = builder
        .build(&server)
        .await
        .expect("create test Codex conversation");

    test.submit_turn_with_permission_profile(
        "hello configured web search",
        PermissionProfile::Disabled,
    )
    .await
    .expect("submit turn");

    let body = resp_mock.single_request().body_json();
    let tool = find_web_search_tool(&body);
    assert_eq!(
        tool,
        &json!({
            "type": "web_search",
            "external_web_access": true,
            "search_context_size": "high",
            "filters": {
                "allowed_domains": ["example.com"],
            },
            "user_location": {
                "type": "approximate",
                "country": "US",
                "city": "New York",
                "timezone": "America/New_York",
            },
        })
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn indexed_web_search_mode_sets_indexed_access() -> anyhow::Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_mock_server().await;
    let resp_mock = responses::mount_sse_sequence(
        &server,
        vec![
            responses::sse_completed("before-refresh"),
            responses::sse_completed("after-refresh"),
        ],
    )
    .await;
    let home = Arc::new(tempfile::TempDir::new()?);
    let config_path = AbsolutePathBuf::from_absolute_path(home.path().join("config.toml"))?;
    std::fs::write(&config_path, "web_search = \"indexed\"\n")?;
    let test = test_codex()
        .with_home(home)
        .with_model("gpt-5.2")
        .build_with_auto_env(&server)
        .await?;

    test.submit_turn_with_permission_profile("before refresh", PermissionProfile::Disabled)
        .await?;

    // Runtime refreshes replace the user layer, but web search stays session-static.
    let current_config = test.codex.config().await;
    let mut refreshed_config = current_config.as_ref().clone();
    refreshed_config.web_search_mode_was_explicit = false;
    refreshed_config
        .web_search_mode
        .set(WebSearchMode::Cached)?;
    refreshed_config.config_layer_stack = refreshed_config
        .config_layer_stack
        .with_user_config(&config_path, toml::Value::Table(Default::default()))?;
    assert_eq!(
        test.codex
            .refresh_runtime_config(current_config, refreshed_config)
            .await,
        ConfigRefreshOutcome::Published,
    );

    test.submit_turn_with_permission_profile("after refresh", PermissionProfile::Disabled)
        .await?;

    let requests = resp_mock.requests();
    assert_eq!(requests.len(), 2);
    for request in requests {
        assert_eq!(
            find_web_search_tool(&request.body_json()),
            &json!({
                "type": "web_search",
                "external_web_access": true,
                "indexed_web_access": true,
            }),
        );
    }
    Ok(())
}

#[tokio::test]
async fn claude_standalone_search_borrows_chatgpt() -> anyhow::Result<()> {
    assert_claude_standalone_search(SearchLogin::Chatgpt).await
}

#[tokio::test]
async fn claude_standalone_search_refuses_api_key_billing() -> anyhow::Result<()> {
    assert_claude_standalone_search(SearchLogin::ApiKeyOnly).await
}

#[derive(Clone, Copy)]
enum SearchLogin {
    Chatgpt,
    ApiKeyOnly,
}

async fn assert_claude_standalone_search(login: SearchLogin) -> anyhow::Result<()> {
    use codex_extension_api::ConversationHistory;
    use codex_extension_api::ExtensionData;
    use codex_extension_api::ExtensionRegistryBuilder;
    use codex_extension_api::FunctionCallError;
    use codex_extension_api::NoopTurnItemEmitter;
    use codex_extension_api::ToolCall;
    use codex_extension_api::ToolCallSource;
    use codex_extension_api::ToolName;
    use codex_extension_api::ToolPayload;
    use codex_http_client::HttpClientFactory;
    use codex_http_client::OutboundProxyPolicy;
    use codex_login::AuthCredentialsStoreMode;
    use codex_login::AuthKeyringBackendKind;
    use codex_login::AuthManager;
    use codex_login::AuthRouteConfig;
    use codex_login::CodexAuth;
    use codex_model_provider_info::ModelProviderAdapter;
    use codex_model_provider_info::ModelProviderInfo;
    use codex_protocol::models::ResponseItem;
    use codex_protocol::openai_models::AnthropicModelCapabilities;
    use codex_protocol::openai_models::AnthropicThinkingMode;
    use codex_protocol::openai_models::ModelVisibility;
    use codex_utils_output_truncation::TruncationPolicy;
    use wiremock::Mock;
    use wiremock::ResponseTemplate;
    use wiremock::matchers::method;
    use wiremock::matchers::path;

    skip_if_no_network!(Ok(()));
    let server = wiremock::MockServer::start().await;
    mock_server::run(&[&server], async {
    let home = Arc::new(tempfile::TempDir::new()?);
    // The daemon gives conversations and personal ChatGPT accounts distinct live controllers.
    let managed = codex_http_client::NetworkPolicyController::default();
    let local = codex_http_client::NetworkPolicyController::default();
    for controller in [&managed, &local] {
        assert!(controller.publish(controller.policy().revision(), codex_http_client::DestinationPolicy::Unrestricted));
    }
    let policy = managed.policy().restrict_to_endpoints(
        [
            format!(
                "{}/v1/models?client_version={}",
                server.uri(),
                codex_models_manager::client_version_to_whole()
            )
            .parse()?,
            format!("{}/v1/alpha/search", server.uri()).parse()?,
        ]
        .into(),
    );
    let auth = match login {
        SearchLogin::Chatgpt => {
            std::fs::write(
                home.path().join("auth.json"),
                serde_json::to_vec(&json!({
                    "auth_mode": "chatgpt",
                    "tokens": {
                        "id_token": "e30.e30.signature",
                        "access_token": "search-chatgpt-token",
                        "refresh_token": "search-refresh-token",
                        "account_id": "search-chatgpt-account"
                    },
                    "last_refresh": chrono::Utc::now()
                }))?,
            )?;
            AuthManager::shared(
                home.path().to_path_buf(),
                /*enable_codex_api_key_env*/ false,
                AuthCredentialsStoreMode::File,
                /*forced_chatgpt_workspace_id*/ None,
                /*chatgpt_base_url*/ None,
                AuthKeyringBackendKind::default(),
                AuthRouteConfig::from_http_client_factory(
                    HttpClientFactory::new(OutboundProxyPolicy::ReqwestDefault)
                        .with_network_policy(policy.clone()),
                ).with_local_bootstrap_factory(
                    HttpClientFactory::new(OutboundProxyPolicy::ReqwestDefault)
                        .with_network_policy(local.policy().restrict_to_policy_endpoints(&policy)),
                ),
            )
            .await
        }
        SearchLogin::ApiKeyOnly => codex_core::test_support::auth_manager_from_auth_with_home(
            CodexAuth::from_api_key("must-not-bill"),
            home.path().to_path_buf(),
        ),
    };
    let mut openai_catalog = codex_models_manager::bundled_models_response()?;
    openai_catalog.models.truncate(1);
    openai_catalog.models[0].slug = "openai-search-default".into();
    openai_catalog.models[0].visibility = ModelVisibility::List;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(&openai_catalog))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/alpha/search"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "encrypted_output": "ciphertext", "output": "Search result"
        })))
        .expect(match login {
            SearchLogin::Chatgpt => 1,
            SearchLogin::ApiKeyOnly => 0,
        })
        .mount(&server)
        .await;
    let mut claude_catalog = openai_catalog;
    claude_catalog.models[0].slug = "claude-search-fixture".into();
    claude_catalog.models[0].anthropic = Some(AnthropicModelCapabilities {
        thinking: AnthropicThinkingMode::Disabled,
        max_output_tokens: std::num::NonZeroU32::new(8192).unwrap(),
        supported_efforts: Vec::new(),
        supports_structured_outputs: false,
    });
    let mut registry = ExtensionRegistryBuilder::new();
    codex_web_search_extension::install(&mut registry, auth.clone());
    let registry = Arc::new(registry.build());
    let extensions = registry.clone();
    // Native subscription endpoints are intentionally not redirectable. Build a real
    // Claude thread, but invoke its executor without sending Claude inference.
    let mut builder = test_codex()
        .with_home(home)
        .with_auth_manager(auth)
        .with_extensions(registry)
        .with_config(move |config| {
            config.application_network_policy = policy;
            config
                .model_providers
                .insert("openai".into(), config.model_provider.clone());
            config.model_provider_id = "claude_subscription".into();
            config.model_provider = ModelProviderInfo {
                name: "Claude subscription".into(),
                adapter: ModelProviderAdapter::ClaudeSubscription,
                ..Default::default()
            };
            config.model_providers.insert(
                config.model_provider_id.clone(),
                config.model_provider.clone(),
            );
            config.model = Some("claude-search-fixture".into());
            config.model_catalog = Some(claude_catalog);
            config.web_search_mode.set(WebSearchMode::Live).unwrap();
            config
                .features
                .disable(Feature::StandaloneWebSearch)
                .unwrap();
        });
    let test = builder.build_with_auto_env(&server).await?;
    let session_store = ExtensionData::new("search-session");
    let step_store = ExtensionData::new("search-step");
    step_store.insert(WebSearchMode::Live);
    let executor = extensions
        .tool_contributors()
        .iter()
        .flat_map(|contributor| {
            contributor.tools_for_step(&session_store, test.codex.thread_extension_data(), &step_store)
        })
        .find(|tool| tool.tool_name() == ToolName::namespaced("web", "run"))
        .expect("Claude thread contributes web.run");
    let visible = json!([
        {"type":"message","role":"user","content":[{"type":"input_text","text":"Previous user"}]},
        {"type":"message","role":"assistant","content":[{"type":"output_text","text":"Previous Claude answer"}]},
        {"type":"message","role":"user","content":[{"type":"input_text","text":"Search the web"}]}
    ]);
    let mut replay = visible.clone();
    replay[1]["encrypted_content"] = json!("opaque");
    replay[1]["content"][0]["annotations"] = json!([{"url":"private"}]);
    replay[1]["content"][0]["logprobs"] = json!([{"token":"secret"}]);
    replay[1]["content"]
        .as_array_mut()
        .expect("assistant content")
        .push(json!({"type":"input_text","text":"metadata"}));
    let history: Vec<ResponseItem> = serde_json::from_value(replay)?;
    let payload = ToolPayload::Function {
        arguments: json!({"search_query":[{"q":"standalone web search"}]}).to_string(),
    };
    let call = || ToolCall {
            turn_id: "search-turn".into(),
            call_id: "search-call".into(),
            tool_name: ToolName::namespaced("web", "run"),
            model: "claude-search-fixture".into(),
            codex_turn_metadata: None,
            truncation_policy: TruncationPolicy::Tokens(2000),
            source: ToolCallSource::Direct,
            conversation_history: ConversationHistory::new(history.clone()),
            turn_item_emitter: Arc::new(NoopTurnItemEmitter),
            attachment_store: Arc::new(codex_attachment_store::InlineAttachmentStore),
            ephemeral: false,
            environments: Vec::new(),
            payload: payload.clone(),
        };
    let result = executor.handle(call()).await;
    match login {
        SearchLogin::Chatgpt => {
            let output = result?;
            assert_eq!(
                serde_json::to_value(output.to_response_item("search-call", &payload))?,
                json!({"type":"function_call_output","call_id":"search-call",
                    "output":[{"type":"input_text","text":"Search result"}]})
            );
            let requests = server.received_requests().await.unwrap();
            let search = requests
                .iter()
                .find(|r| r.url.path() == "/v1/alpha/search")
                .expect("delegated search");
            assert_eq!(
                (
                    search.headers["authorization"].to_str()?,
                    search.headers["chatgpt-account-id"].to_str()?
                ),
                ("Bearer search-chatgpt-token", "search-chatgpt-account"),
            );
            assert!(
                requests
                    .iter()
                    .any(|request| request.url.path() == "/v1/models")
            );
            let body = search.body_json::<Value>()?;
            assert_eq!(
                (&body["model"], &body["input"]),
                (
                    &json!("openai-search-default"),
                    &visible
                )
            );
            // The borrower's live policy still gates sending its conversation to the delegate.
            assert!(managed.publish(managed.policy().revision(), codex_http_client::DestinationPolicy::Restricted {
                allowed_hosts: Default::default(),
            }));
            assert!(matches!(executor.handle(call()).await, Err(FunctionCallError::RespondToModel(message))
                if message == "destination denied by application network policy"));
        }
        SearchLogin::ApiKeyOnly => {
            assert!(
                matches!(result, Err(FunctionCallError::RespondToModel(message))
                if message == "Web search for Claude conversations needs an active ChatGPT login; choose one with /account.")
            );
            assert!(server.received_requests().await.unwrap().is_empty());
        }
    }
    test.codex.shutdown_and_wait().await?;
    server.verify().await;
    Ok(())
    })
    .await
}
