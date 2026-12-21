use super::session_lifecycle_requests::recorded_params;
use super::session_lifecycle_requests::start_recording_remote_app_server;
use super::*;
use crate::chatwidget::SessionDraft;
use crate::status::StatusAccountDisplay;
use clap::Parser;
use codex_app_server_client::AppServerEvent;
use codex_app_server_protocol::AccountUpdatedNotification;
use codex_app_server_protocol::AuthMode;
use codex_app_server_protocol::ModelProviderOption;
use codex_app_server_protocol::ServerNotification;
use codex_protocol::account::PlanType;
use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::KeyModifiers;
use pretty_assertions::assert_eq;

#[tokio::test]
async fn session_draft_switches_provider_without_creating_threads_or_losing_input() -> Result<()> {
    let (mut app, mut events, _ops) = Box::pin(make_test_app_with_channels()).await;
    let http = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(
            serde_json::json!({"accounts": [{"id": "test-account", "plan_type": "pro", "workspace_backend_origin": "https://chatgpt.com", "account_routing_override": "NO_CONSTRAINT"}]}),
        ))
        .mount(&http)
        .await;
    app.config.chatgpt_base_url = format!("{}/backend-api", http.uri());
    app.config.cli_auth_credentials_store_mode = codex_login::AuthCredentialsStoreMode::File;
    let claude_id = codex_login::anthropic::AccountStore::new(app.config.codex_home.to_path_buf())
        .upsert(
            codex_login::anthropic::AccountInfo {
                identity: codex_login::anthropic::AccountIdentity::new("synthetic")?,
                email: Some("claude@example.test".into()),
                organization_uuid: None,
                organization_name: None,
            },
            codex_login::anthropic::SubscriptionGrant::bearer_only("synthetic".into())?,
        )
        .await?
        .to_string();
    let mut catalog = codex_models_manager::bundled_models_response()?;
    let mut claude_model = catalog.models[0].clone();
    claude_model.slug = "claude-sonnet-5".into();
    claude_model.display_name = "Sonnet 5".into();
    claude_model.anthropic = Some(codex_protocol::openai_models::AnthropicModelCapabilities {
        thinking: codex_protocol::openai_models::AnthropicThinkingMode::Disabled,
        max_output_tokens: std::num::NonZeroU32::new(8192).unwrap(),
        supported_efforts: Vec::new(),
        supports_structured_outputs: false,
    });
    catalog.models.push(claude_model);
    let path = app.config.codex_home.join("models.json").to_path_buf();
    std::fs::write(&path, serde_json::to_vec(&catalog)?)?;
    app.config.model_catalog = Some(catalog);
    std::fs::write(
        app.config.codex_home.join("config.toml"),
        format!(
            "cli_auth_credentials_store = \"file\"\nchatgpt_base_url = {:?}\nmodel_catalog_json = {path:?}\n",
            app.config.chatgpt_base_url
        ),
    )?;
    app_test_support::write_chatgpt_auth(
        &app.config.codex_home,
        app_test_support::ChatGptAuthFixture::new("test-access-token")
            .account_id("test-account")
            .chatgpt_account_id("test-account")
            .chatgpt_user_id("test-user")
            .plan_type("pro"),
        codex_login::AuthCredentialsStoreMode::File,
    )
    .expect("test account fixture");
    let (mut server, requests, proxy) =
        Box::pin(start_recording_remote_app_server(&app.config)).await?;
    let mut tui = tui::test_support::make_test_tui()?;
    app.chat_widget.session_draft = Some(SessionDraft::Editing);
    // Routing discovery can publish the global login after draft bootstrap has
    // already resolved a different account for the new conversation.
    let selected_account = Some(StatusAccountDisplay::ChatGpt {
        email: Some("main@example.com".into()),
        plan: Some("Pro".into()),
        workspace: None,
    });
    app.chat_widget.test_account_mut().display = selected_account.clone();
    app.handle_app_server_event(
        &server,
        AppServerEvent::ServerNotification(Box::new(ServerNotification::AccountUpdated(
            AccountUpdatedNotification {
                reason: None,
                auth_mode: Some(AuthMode::Chatgpt),
                plan_type: Some(PlanType::Plus),
            },
        ))),
    )
    .await;
    assert_eq!(
        app.chat_widget.status_account_display(),
        selected_account.as_ref()
    );
    // Usage resolves the displayed fresh-root account before checking access; it must
    // neither trust stale signed-out flags nor create a conversation to discover identity.
    for command in ["/usage", "/usage daily"] {
        if command == "/usage daily" {
            // A payer refresh cannot grant or revoke the connection's reported authority.
            assert!(app.chat_widget.has_codex_backend_auth());
            app.chat_widget
                .update_account_state(crate::app_server_session::SessionAccount {
                    requires_openai_auth: app.chat_widget.requires_openai_auth(),
                    ..Default::default()
                });
        }
        while events.try_recv().is_ok() {}
        app.chat_widget.insert_str(command);
        app.chat_widget
            .handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let event = std::iter::from_fn(|| events.try_recv().ok())
            .find(|event| matches!(event, AppEvent::Usage { .. }))
            .expect("draft usage request");
        Box::pin(app.handle_event(&mut tui, &mut server, event)).await?;
        if command == "/usage" {
            // A concurrent identity refresh may supersede the read, not the user's command.
            app.read_displayed_account(&server);
        } else {
            assert_eq!(app.chat_widget.composer_text_with_pending(), "");
            app.chat_widget.insert_str("typed during the account read");
        }
        app.settle_server_ui_requests(&mut tui, &mut server).await?;
        if command == "/usage daily" {
            assert_eq!(
                app.chat_widget.composer_text_with_pending(),
                "typed during the account read"
            );
            app.chat_widget
                .handle_key_event(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        }
        assert!(
            app.chat_widget.has_codex_backend_auth(),
            "draft account: {:?}",
            app.account_ui.displayed
        );
        assert_eq!(app.chat_widget.session_draft, Some(SessionDraft::Editing));
        assert_eq!(app.chat_widget.thread_id(), None);
        let replies = std::iter::from_fn(|| events.try_recv().ok()).collect::<Vec<_>>();
        assert!(
            !replies
                .iter()
                .any(|event| matches!(event, AppEvent::StartDraftSession))
        );
        if command == "/usage daily" {
            assert!(
                replies.iter().any(|event| matches!(
                    event,
                    AppEvent::OpenAnalytics {
                        view: Some(crate::analytics::TokenActivityView::Daily)
                    }
                )),
                "{replies:?}"
            );
        }
        app.chat_widget
            .handle_key_event(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    }
    let account_reads = recorded_params(&requests, "account/read");
    assert_eq!(account_reads.len(), 3);
    assert!(account_reads.iter().all(|params| {
        params
            .get("threadId")
            .is_none_or(serde_json::Value::is_null)
            && params
                .get("newThread")
                .is_some_and(serde_json::Value::is_object)
    }));
    assert_eq!(
        recorded_params(&requests, "thread/start"),
        Vec::<serde_json::Value>::new()
    );
    // Preferences and names do not start a thread, even when submitted with Enter.
    for command in ["/account", "/rename Fix login"] {
        app.chat_widget.insert_str(command);
        app.chat_widget
            .handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.chat_widget.session_draft, Some(SessionDraft::Editing));
        assert_eq!(app.chat_widget.composer_text_with_pending(), "");
        if command == "/account" {
            let event = std::iter::from_fn(|| events.try_recv().ok())
                .find(|event| {
                    matches!(
                        event,
                        AppEvent::ProviderModel(ProviderModelEvent::DraftAccounts)
                    )
                })
                .expect("draft account menu");
            Box::pin(app.handle_event(&mut tui, &mut server, event)).await?;
            app.settle_server_ui_requests(&mut tui, &mut server).await?;
            assert!(render_bottom_popup(&app.chat_widget, 80).contains("test-account"));
            app.chat_widget
                .handle_key_event(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        }
    }
    assert_eq!(
        app.chat_widget.draft_context.name.as_deref(),
        Some("Fix login")
    );
    // Sign-in belongs to the provider, not to a thread that could not be created.
    app.chat_widget.session_draft = Some(SessionDraft::AwaitingSignIn(
        codex_app_server_protocol::AccountProvider::ClaudeSubscription,
    ));
    while events.try_recv().is_ok() {}
    app.chat_widget.insert_str("/account");
    app.chat_widget
        .handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(
        app.chat_widget.session_draft,
        Some(SessionDraft::AwaitingSignIn(
            codex_app_server_protocol::AccountProvider::ClaudeSubscription
        ))
    );
    assert!(
        std::iter::from_fn(|| events.try_recv().ok()).any(|event| matches!(
            event,
            AppEvent::ProviderModel(ProviderModelEvent::DraftAccounts)
        ))
    );
    assert_eq!(
        recorded_params(&requests, "thread/start"),
        Vec::<serde_json::Value>::new()
    );
    app.chat_widget.restore_session_draft();
    let current = app.chat_widget.draft_model();
    app.load_new_chat(&server, Some(current));
    app.settle_server_ui_requests(&mut tui, &mut server).await?;
    assert_eq!(app.chat_widget.session_draft, Some(SessionDraft::Editing));
    app.chat_widget
        .handle_model_slot(crate::chatwidget::ModelSlotKey::Save(2), false);
    assert!(
        app.local_settings
            .codex_home
            .join("model-slots/2")
            .is_file(),
        "{:?}",
        std::iter::from_fn(|| events.try_recv().ok()).collect::<Vec<_>>()
    );
    let reserve = async |app: &mut App,
                         tui: &mut tui::Tui,
                         server: &mut AppServerSession,
                         percent| {
        app.weekly_reserve(server, Some(percent));
        app.settle_server_ui_requests(tui, server).await?;
        let changed = time::timeout(Duration::from_secs(10), async {
            loop {
                let event = server.next_event().await.expect("connected app-server").event;
                if matches!(&event, AppServerEvent::ServerNotification(n) if matches!(**n, ServerNotification::WeeklyReserveChanged(_))) {
                    break event;
                }
            }
        }).await?;
        app.handle_app_server_event(server, changed).await;
        app.settle_server_ui_requests(tui, server).await
    };
    reserve(&mut app, &mut tui, &mut server, 10).await?;
    assert!(render_bottom_popup(&app.chat_widget, /*width*/ 80).contains("10% reserved"));
    app.chat_widget.insert_str("Keep this draft");
    app.chat_widget.attach_image(
        app.config.cwd.join("draft-image.png").to_path_buf(),
        crate::chatwidget::ClipboardPasteContext::Composer,
    );
    let original_input = serde_json::to_value(app.chat_widget.capture_thread_input_state())?
        .get("composer")
        .expect("serialized composer")
        .clone();
    let claude = "claude_subscription";
    let prior = codex_app_server_protocol::DraftReadResponse {
        accounts: HashMap::from([(claude.to_owned(), claude_id.clone())]),
        model: Some(codex_app_server_protocol::DraftModel {
            provider: claude.into(),
            model: "claude-sonnet-5".into(),
            effort: None,
            service_tier: None,
            transport: codex_protocol::openrouter::OpenRouterTransport::default(),
        }),
    };
    std::fs::write(
        app.config.codex_home.join("new-chat.json"),
        serde_json::to_vec(&prior)?,
    )?;
    app.chat_widget.draft_context.accounts = None;
    app.load_new_chat(&server, None);
    app.settle_server_ui_requests(&mut tui, &mut server).await?;
    assert_eq!(
        app.chat_widget.session_draft,
        Some(SessionDraft::Editing),
        "{:?}",
        std::iter::from_fn(|| events.try_recv().ok()).collect::<Vec<_>>()
    );
    assert_eq!(app.chat_widget.current_model(), "claude-sonnet-5");
    assert_eq!(
        app.chat_widget.draft_account_id(claude),
        Some(claude_id.as_str())
    );
    assert!(render_bottom_popup(&app.chat_widget, 100).contains("claude@example.test"));
    app.select_draft_account(
        &server,
        codex_app_server_protocol::AccountProvider::ClaudeSubscription,
        claude_id.clone(),
    );
    app.settle_server_ui_requests(&mut tui, &mut server).await?;
    assert_eq!(app.chat_widget.session_draft, Some(SessionDraft::Editing));
    assert_eq!(recorded_params(&requests, "thread/account/select").len(), 1);
    app.browse_draft_models(&server);
    app.settle_server_ui_requests(&mut tui, &mut server).await?;
    let menu = render_bottom_popup(&app.chat_widget, 120);
    assert!(menu.contains("Sonnet 5"), "{menu}");
    // Cached rows paint first. Revalidation must target only the draft's selected
    // subscription, even when the backend defaults to another provider.
    let live = std::iter::from_fn(|| events.try_recv().ok())
        .find(|event| matches!(event, AppEvent::ProviderModel(ProviderModelEvent::Poll(_))))
        .expect("refresh cached Claude rows immediately");
    for ch in "sonn".chars() {
        app.chat_widget.handle_key_event(KeyCode::Char(ch).into());
    }
    let before = recorded_params(&requests, "model/list").len();
    Box::pin(app.handle_event(&mut tui, &mut server, live)).await?;
    app.settle_server_ui_requests(&mut tui, &mut server).await?;
    let reads = recorded_params(&requests, "model/list");
    assert_eq!(reads.len(), before + 1);
    assert_eq!(reads[before]["refresh"], true);
    assert_eq!(reads[before]["modelProvider"], claude);
    assert_eq!(reads[before]["accountId"], claude_id);
    let refreshed = render_bottom_popup(&app.chat_widget, 120);
    assert!(
        refreshed.contains("sonn") && refreshed.contains("Sonnet 5"),
        "{refreshed}"
    );
    app.chat_widget.handle_key_event(KeyCode::Esc.into());
    let sonnet = app
        .model_catalog
        .models()
        .iter()
        .find(|model| model.model == "claude-sonnet-5")
        .unwrap()
        .clone();
    let mut missing = app.chat_widget.draft_model();
    missing.model = "missing".into();
    app.load_new_chat(&server, Some(missing));
    app.settle_server_ui_requests(&mut tui, &mut server).await?;
    assert_eq!(
        app.chat_widget.session_draft,
        Some(SessionDraft::Unavailable)
    );
    for chatgpt in [false, true] {
        let selection = if chatgpt {
            app.chat_widget
                .handle_model_slot(crate::chatwidget::ModelSlotKey::Recall(2), false);
            std::iter::from_fn(|| events.try_recv().ok())
                .find_map(|event| match event {
                    AppEvent::ProviderModel(resolve @ ProviderModelEvent::Resolve { .. }) => {
                        Some(resolve)
                    }
                    _ => None,
                })
                .expect("Alt+2 selects the saved OpenAI model from Claude")
        } else {
            ProviderModelEvent::Start(Box::new(ProviderModelChoice {
                effort: sonnet.default_reasoning_effort.clone(),
                provider: ModelProviderOption {
                    id: claude.into(),
                    name: "Claude subscription".into(),
                },
                model: sonnet.clone(),
            }))
        };
        app.handle_provider_model_event(&mut tui, &mut server, selection)
            .await;
        app.settle_server_ui_requests(&mut tui, &mut server).await?;
        assert_eq!(app.chat_widget.session_draft, Some(SessionDraft::Editing));
        assert_eq!(
            serde_json::to_value(app.chat_widget.capture_thread_input_state())?["composer"],
            original_input
        );
        assert_eq!(app.chat_widget.thread_id(), None);
        assert_eq!(
            recorded_params(&requests, "thread/start"),
            Vec::<serde_json::Value>::new()
        );
        assert_eq!(
            render_bottom_popup(&app.chat_widget, /*width*/ 80).contains("10% reserved"),
            chatgpt
        );
        // Reload must pin this draft's provider even if another TUI changes the global default.
        let retained = crate::reload::RetainedInput {
            active_ssh: None,
            primary: None,
            overview: false,
            draft: None,
            unstarted: Some(crate::reload::RetainedSessionDraft {
                settings: app.chat_widget.draft_model(),
                context: app.chat_widget.draft_context.clone(),
                cwd: app.config.cwd.clone(),
                input: app.chat_widget.capture_thread_input_state().unwrap(),
            }),
            kill_buffer: app.chat_widget.take_kill_buffer_snapshot(),
            terminal: None,
            cwd: Some(app.config.cwd.clone()),
            threads: HashMap::new(),
            detached: HashMap::new(),
        };
        let retained: crate::reload::RetainedInput =
            serde_json::from_slice(&serde_json::to_vec(&retained)?)?;
        let mut cli = crate::cli::Cli::try_parse_from(["codex", "--prompt", "must not replay"])?;
        retained.prepare_cli(&mut cli);
        assert!(cli.prompt.is_none() && cli.model.is_none() && cli.resume_session_id.is_none());
        assert_eq!(cli.config_overrides.raw_overrides, Vec::<String>::new());
        let restored = retained.unstarted.as_ref().unwrap();
        assert_eq!(restored.settings, app.chat_widget.draft_model());
        assert_eq!(restored.context.name, app.chat_widget.draft_context.name);
        assert_eq!(
            restored.context.accounts,
            app.chat_widget.draft_context.accounts
        );
        assert_eq!(
            serde_json::to_value(retained.unstarted.unwrap().input)?["composer"],
            original_input
        );
    }
    assert!(
        app.chat_widget.has_codex_backend_auth(),
        "draft account: {:?}",
        app.account_ui.displayed
    );
    insta::assert_snapshot!(
        "session_draft_provider_switch",
        render_bottom_popup(&app.chat_widget, /*width*/ 80)
    );

    reserve(&mut app, &mut tui, &mut server, 0).await?;
    assert!(!render_bottom_popup(&app.chat_widget, /*width*/ 80).contains("% reserved"));

    // Visiting another conversation must not discard an unstarted composer's input.
    let replacement = app.chatwidget_init_for_forked_or_resumed_thread(
        &mut tui,
        app.config.clone(),
        /*initial_user_message*/ None,
    );
    app.replace_chat_widget(ChatWidget::new_with_app_event(replacement));
    assert!(app.agents_overview.parked_draft.is_some());
    assert!(
        app.restore_parked_session_draft(&mut tui, &mut server)
            .await?
    );
    Box::pin(app.settle_navigation(&mut tui, &mut server)).await?;
    app.settle_server_ui_requests(&mut tui, &mut server).await?;
    assert_eq!(
        serde_json::to_value(app.chat_widget.capture_thread_input_state())?["composer"],
        original_input
    );
    assert_eq!(
        recorded_params(&requests, "thread/start"),
        Vec::<serde_json::Value>::new()
    );

    while events.try_recv().is_ok() {}
    app.chat_widget
        .handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.chat_widget.session_draft, Some(SessionDraft::Starting));
    assert_eq!(
        std::iter::from_fn(|| events.try_recv().ok())
            .filter(|event| matches!(event, AppEvent::StartDraftSession))
            .count(),
        1
    );
    // A rejected creation restores the submitted input, including its attachment, for retry.
    app.pending_startup_thread_start = true;
    app.handle_startup_thread_started(&mut server, Err(TypedRequestError::Server {
        method: "thread/start".into(),
        source: JSONRPCErrorError {
            code: -32600, message: "sign-in needed".into(),
            data: Some(serde_json::json!({"codexErrorInfo": {"signInRequired": {"provider": "claudeSubscription", "account": "claude@example.test"}}})),
        },
    }.into()))
        .await?;
    assert_eq!(
        app.chat_widget.session_draft,
        Some(SessionDraft::AwaitingSignIn(
            codex_app_server_protocol::AccountProvider::ClaudeSubscription
        ))
    );
    app.handle_sign_in_recovery(
        &mut tui,
        &mut server,
        sign_in_required::RecoveryEvent::Retry(
            codex_app_server_protocol::AccountProvider::ClaudeSubscription,
        ),
    )
    .await?;
    app.settle_server_ui_requests(&mut tui, &mut server).await?;
    assert_eq!(app.chat_widget.session_draft, Some(SessionDraft::Editing));
    assert_eq!(
        serde_json::to_value(app.chat_widget.capture_thread_input_state())?["composer"],
        original_input
    );
    let mut plan = app.chat_widget.effective_collaboration_mode();
    plan.mode = ModeKind::Plan;
    app.chat_widget.set_effective_collaboration_mode(plan);
    app.chat_widget
        .handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    app.start_draft_session(&server);
    app.start_draft_session(&server);
    let started = time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(AppEvent::StartupThreadStarted { result, .. }) = events.recv().await {
                break result;
            }
        }
    })
    .await??;
    assert_eq!(recorded_params(&requests, "thread/start").len(), 1);
    assert_eq!(started.session.thread_name.as_deref(), Some("Fix login"));
    assert_eq!(
        started.session.model_provider_id,
        app.config.model_provider_id
    );
    let thread_id = started.session.thread_id;
    app.handle_startup_thread_started(&mut server, Ok(started))
        .await?;
    assert_eq!(
        app.chat_widget.active_collaboration_mode_kind(),
        ModeKind::Plan
    );
    assert_eq!(app.chat_widget.thread_id(), Some(thread_id));
    server
        .request_handle()
        .request_typed::<codex_app_server_protocol::ThreadUnsubscribeResponse>(
            ClientRequest::ThreadUnsubscribe {
                request_id: codex_app_server_protocol::RequestId::String(
                    Uuid::new_v4().to_string(),
                ),
                params: codex_app_server_protocol::ThreadUnsubscribeParams {
                    thread_id: thread_id.to_string(),
                },
            },
        )
        .await?;
    server.shutdown().await?;
    proxy.abort();
    let _ = proxy.await;
    Ok(())
}

#[tokio::test]
async fn session_draft_reconnects_without_creating_or_submitting_a_thread() -> Result<()> {
    let (mut app, mut events, _ops) = Box::pin(make_test_app_with_channels()).await;
    let (mut server, _, proxy) = Box::pin(start_recording_remote_app_server(&app.config)).await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = crate::resolve_remote_addr(&format!("ws://{}", listener.local_addr()?))?;
    let backend = tokio::spawn(async move {
        let (stream, _) = listener.accept().await?;
        disconnect::serve_reconnect_requests(
            tokio_tungstenite::accept_async(stream).await?,
            |request| {
                std::future::ready((request.method == "draft/read").then(|| {
                    serde_json::json!({
                        "result": {"accounts": {}, "model": null}
                    })
                }))
            },
        )
        .await
    });
    app.chat_widget.session_draft = Some(SessionDraft::Editing);
    app.chat_widget.insert_str("Still unsent");
    app.app_server_target = AppServerTarget::Remote { endpoint };
    assert!(app.begin_reconnect());
    assert!(app.reconnect.presentation == reconnect::ReconnectPresentation::Draft);
    let mut tui = tui::test_support::make_test_tui()?;
    let connected = Box::pin(reconnect::reconnect(
        server.backend_id(),
        app.app_server_target.clone(),
        app.config.clone(),
        app.local_settings.clone(),
        /*thread_id*/ None,
        /*remote_cwd*/ None,
        reconnect::ReconnectPresentation::Draft,
    ))
    .await?;
    app.finish_reconnect(
        &mut tui,
        &mut server,
        &mut events,
        connected,
        CODEX_CLI_VERSION,
    )
    .await?;
    app.settle_server_ui_requests(&mut tui, &mut server).await?;
    // The replacement server's catalogue is empty: retain the text, not permission to substitute.
    assert_eq!(
        app.chat_widget.session_draft,
        Some(SessionDraft::Unavailable)
    );
    assert_eq!(app.chat_widget.composer_text_with_pending(), "Still unsent");
    server.shutdown().await?;
    let methods = time::timeout(Duration::from_secs(5), backend).await???;
    assert!(methods.iter().any(|method| method == "model/list"));
    assert!(
        !methods
            .iter()
            .any(|method| matches!(method.as_str(), "thread/start" | "turn/start"))
    );
    proxy.abort();
    let _ = proxy.await;
    Ok(())
}
