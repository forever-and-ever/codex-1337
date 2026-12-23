//! Model-family presentation at constrained sizes and with configured list bindings.

use super::app_server::configured_thread_session;
use super::*;
use pretty_assertions::assert_eq;

#[tokio::test]
async fn model_picker_compact_hint_and_actions_follow_configured_bindings() {
    let (mut chat, mut rx, _op_rx) = make_chatwidget_manual(Some("gpt-5.5")).await;
    let mut keymap = crate::keymap::RuntimeKeymap::defaults();
    keymap.list.accept = vec![key_hint::plain(KeyCode::F(3))];
    keymap.list.cancel = vec![key_hint::plain(KeyCode::F(2))];
    chat.bottom_pane.set_keymap_bindings(&keymap);
    chat.open_all_models_popup();
    let popup = render_bottom_popup(&chat, /*width*/ 40);
    assert_eq!(popup.lines().last().unwrap().trim(), "f3 select · f2 back");
    chat.handle_key_event(KeyEvent::from(KeyCode::F(3)));
    assert_matches!(rx.try_recv(), Ok(AppEvent::OpenReasoningPopup { .. }));
    chat.handle_key_event(KeyEvent::from(KeyCode::F(2)));
    assert!(chat.no_modal_or_popup_active());
}

#[tokio::test]
async fn model_picker_opens_after_discovery_populates_an_empty_catalog() {
    let (mut chat, mut rx, _op_rx) = make_chatwidget_manual(Some("gpt-5.5")).await;
    let crate::app_server_session::BootstrapAccount::Loaded(account) = std::mem::replace(
        &mut chat.account,
        crate::app_server_session::BootstrapAccount::AwaitingResume,
    ) else {
        panic!("manual fixture has a captured payer");
    };
    chat.update_backend_authority(crate::app_server_session::BackendAuthority::Reported(Some(
        codex_app_server_protocol::AuthMode::Headers,
    )));
    chat.open_model_popup();
    assert!(chat.model_popup_request.is_none());
    assert!(chat.status_account_display().is_none());
    assert!(chat.current_plan_type().is_none());
    assert!(chat.has_codex_backend_auth());
    let refusal = drain_insert_history_normalized(&mut rx)
        .iter()
        .map(|lines| lines_to_single_string(lines))
        .collect::<String>();
    assert!(refusal.contains(chat.account_ready_reason().expect("pending payer reason")));
    let presets = chat.model_catalog.models().to_vec();
    chat.update_account_state(account);
    assert!(chat.account_ready_reason().is_none());
    assert!(chat.has_codex_backend_auth());
    chat.thread_id = Some(ThreadId::new());
    assert!(chat.model_catalog.models().is_empty());
    chat.open_model_popup();
    let loading = render_bottom_popup(&chat, /*width*/ 80);
    let loading_title = loading.lines().find(|line| line.contains("Loading models"));
    insta::assert_snapshot!(loading_title.unwrap().trim(), @"Loading models…");
    let obsolete = chat.model_popup_request.as_ref().unwrap().id();
    chat.handle_key_event(KeyCode::Esc.into());
    assert!(chat.no_modal_or_popup_active());
    chat.open_model_popup();
    assert!(!chat.on_models_loaded(
        obsolete,
        Ok(crate::model_catalog::ModelListing {
            models: presets.clone(),
            providers: chat.model_catalog.providers.clone()
        })
    ));
    let request_id = chat.model_popup_request.as_ref().unwrap().id();
    assert!(chat.on_models_loaded(
        request_id,
        Ok(crate::model_catalog::ModelListing {
            models: presets,
            providers: chat.model_catalog.providers.clone()
        })
    ));
    let popup = render_bottom_popup(&chat, /*width*/ 80);
    assert_chatwidget_snapshot!("model_selection_after_discovery", popup);
}

#[tokio::test]
async fn daybreak_refresh_releases_queued_input_only_after_the_current_lookup_finishes() {
    let (mut chat, _events, mut ops) = make_chatwidget_manual(Some("gpt-5.5")).await;
    chat.thread_id = Some(ThreadId::new());
    chat.test_account_mut().display = Some(StatusAccountDisplay::ApiKey);
    chat.set_feature_enabled(Feature::CliDaybreak, /*enabled*/ true);
    chat.set_feature_enabled(Feature::ApiKeyCyberAccessPrograms, /*enabled*/ true);
    chat.set_daybreak_enabled(/*enabled*/ true);
    chat.refresh_account_scoped_models();
    let stale = chat.model_popup_request.as_ref().unwrap().id();
    assert!(chat.queue_user_message("queued prompt".into()));
    chat.refresh_account_scoped_models();
    let current = chat.model_popup_request.as_ref().unwrap().id();

    chat.on_models_loaded(
        stale,
        Ok(crate::model_catalog::ModelListing {
            models: Vec::new(),
            providers: Vec::new(),
        }),
    );
    assert_eq!(chat.queued_user_message_texts(), ["queued prompt"]);
    chat.on_models_loaded(current, Err("discovery timed out".into()));
    // Explicit Daybreak must never silently fall back on a failed lookup.
    assert_no_submit_op(&mut ops);
    assert_eq!(chat.queued_user_message_texts(), ["queued prompt"]);
    chat.set_daybreak_enabled(false);
    assert!(chat.maybe_send_next_queued_input());
    assert_matches!(next_submit_op(&mut ops), Op::UserTurn { .. });
    assert!(chat.queued_user_message_texts().is_empty());
}

#[tokio::test]
async fn model_picker_restores_provider_models_and_ignores_late_replies() {
    let (mut chat, mut events, _ops) = make_chatwidget_manual(Some("gpt-5.5")).await;
    let mut session = configured_thread_session(ThreadId::new());
    session.model_provider_id = "openai".into();
    let defaults = chat.model_catalog.models().to_vec();
    let mut alternate = defaults[0].clone();
    alternate.model = "alternate-only".into();
    let alternate = vec![alternate];

    chat.handle_thread_session(session.clone());
    chat.open_model_popup();
    let stale = chat.model_popup_request.as_ref().unwrap().id();
    let mut other = session.clone();
    other.thread_id = ThreadId::new();
    other.model_provider_id = "alternate".into();
    chat.handle_thread_session(other.clone());
    assert!(chat.model_popup_request.is_some());
    chat.open_model_popup();
    assert!(render_bottom_popup(&chat, /*width*/ 80).contains("Loading models"));
    assert_eq!(chat.model_catalog.provider(), Some("alternate"));
    let current = chat.model_popup_request.as_ref().unwrap().id();
    assert!(chat.on_models_loaded(
        current,
        Ok(crate::model_catalog::ModelListing {
            models: alternate.clone(),
            providers: Vec::new()
        })
    ));
    assert!(!chat.model_catalog.is_default_provider());
    assert_eq!(chat.model_catalog.default_models(), defaults);

    while events.try_recv().is_ok() {}
    chat.handle_thread_session(session.clone());
    assert!(chat.model_popup_request.is_none());
    assert!(
        std::iter::from_fn(|| events.try_recv().ok())
            .any(|event| matches!(event, AppEvent::SyncModelCatalog))
    );
    assert!(!chat.on_models_loaded(
        stale,
        Ok(crate::model_catalog::ModelListing {
            models: alternate.clone(),
            providers: Vec::new()
        })
    ));
    assert_eq!(chat.model_catalog.models(), defaults);
    chat.handle_thread_session(other);
    assert_eq!(chat.model_catalog.models(), alternate);
    assert!(chat.model_popup_request.is_none());
    chat.open_model_popup();
    assert!(chat.model_popup_request.is_some());

    chat.clear_account_models(/*except_provider*/ None);
    assert!(chat.model_catalog.models().is_empty());
    chat.handle_thread_session(session);
    assert!(chat.model_catalog.models().is_empty());
}

#[tokio::test]
async fn model_picker_rechecks_a_named_claude_release_once_unless_cancelled() {
    let (mut chat, mut events, _ops) = make_chatwidget_manual(Some("gpt-5.5")).await;
    chat.thread_id = Some(ThreadId::new());
    chat.config.model_provider_id =
        codex_model_provider_info::CLAUDE_SUBSCRIPTION_PROVIDER_ID.into();
    let mut release = get_available_model(&chat, "gpt-5.5");
    release.model = "claude-test-release".into();
    release.id = release.model.clone();
    let response = || {
        Ok(crate::model_catalog::ModelListing {
            models: vec![release.clone()],
            providers: Vec::new(),
        })
    };
    chat.handle_model_command_args(&release.model);
    assert!(chat.wants_live_catalog());
    let first = chat.model_popup_request.as_ref().unwrap().id();
    chat.handle_key_event(KeyCode::Esc.into());
    assert!(!chat.on_models_loaded(first, response()));
    assert!(!chat.model_catalog.models().contains(&release));

    chat.handle_model_command_args(&release.model);
    let second = chat.model_popup_request.as_ref().unwrap().id();
    while events.try_recv().is_ok() {}
    assert!(chat.on_models_loaded(second, response()));
    assert!(chat.model_popup_request.is_none());
    assert!(std::iter::from_fn(|| events.try_recv().ok()).any(|event|
        matches!(event, AppEvent::SelectSessionModel { model, .. } if model == release.model)
    ));
}

#[tokio::test]
async fn legacy_remote_picker_keeps_the_server_catalog_unscoped() {
    let (mut chat, _events, _ops) = make_chatwidget_manual(Some("gpt-5.5")).await;
    let preset = get_available_model(&chat, "gpt-5.5");
    chat.model_catalog = Arc::new(ModelCatalog::new(
        vec![preset.clone()],
        /*provider*/ None,
    ));
    let mut session = configured_thread_session(ThreadId::new());
    session.model_provider_id = "alternate".into();
    chat.handle_thread_session(session);
    chat.open_model_popup();
    assert_eq!(chat.model_catalog.provider(), None);
    assert_eq!(chat.model_catalog.models(), &[preset]);
    let popup = render_bottom_popup(&chat, /*width*/ 80);
    assert_chatwidget_snapshot!("unscoped_remote_model_picker", popup);
}

#[tokio::test]
async fn initial_session_catalog_refresh_restores_reasoning_shortcuts() {
    let (mut chat, mut events, _ops) = make_chatwidget_manual(Some("gpt-5.5")).await;
    set_chatgpt_auth(&mut chat);
    let presets = chat.model_catalog.models().to_vec();
    chat.clear_account_models(/*except_provider*/ None);
    chat.refresh_account_scoped_models();
    let stale = chat.model_popup_request.as_ref().unwrap().id();

    let mut session = configured_thread_session(ThreadId::new());
    session.model = "gpt-5.5".into();
    session.reasoning_effort = Some(ReasoningEffortConfig::Medium);
    chat.handle_thread_session(session);
    assert!(!chat.on_models_loaded(
        stale,
        Ok(crate::model_catalog::ModelListing {
            models: presets.clone(),
            providers: Vec::new()
        })
    ));
    let current = std::iter::from_fn(|| events.try_recv().ok())
        .find_map(|event| match event {
            AppEvent::FetchModels { request_id } if request_id != stale => Some(request_id),
            _ => None,
        })
        .expect("replacement catalog request");
    assert!(chat.on_models_loaded(
        current,
        Ok(crate::model_catalog::ModelListing {
            models: presets,
            providers: Vec::new()
        })
    ));

    chat.handle_key_event(KeyEvent::new(KeyCode::Up, KeyModifiers::SHIFT));
    assert!(
        std::iter::from_fn(|| events.try_recv().ok()).any(|event| matches!(
            event,
            AppEvent::UpdateReasoningEffort(Some(ReasoningEffortConfig::High))
        ))
    );
}
