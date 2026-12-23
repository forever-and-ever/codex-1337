use super::THREAD_TITLE_RECENT_MESSAGES;
use super::recent_conversation_messages;
use crate::app::session_lifecycle::ThreadAttachPresentation;
use crate::app::test_support::make_test_app;
use crate::app::thread_events::ThreadBufferedEvent;
use crate::app_event::AppEvent;
use crate::app_event_sender::AppEventSender;
use crate::chatwidget::tests::helpers::render_bottom_popup;
use crate::test_support::PathBufExt;
use codex_app_server_client::thread_title::THREAD_TITLE_PROMPT_MAX_BYTES;
use codex_app_server_client::thread_title::recent_conversation_thread_title_prompt;
use codex_app_server_protocol::ItemCompletedNotification;
use codex_app_server_protocol::ServerNotification;
use codex_app_server_protocol::ThreadItem;
use codex_app_server_protocol::ThreadItemPayload;
use codex_app_server_protocol::Turn;
use codex_app_server_protocol::TurnStatus;
use codex_app_server_protocol::UserInput;
use codex_model_provider_info::ModelProviderInfo;
use codex_protocol::models::MessagePhase;
use core_test_support::responses;
use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::KeyModifiers;
use pretty_assertions::assert_eq;
use tempfile::tempdir;
use tokio::sync::mpsc::unbounded_channel;

#[tokio::test]
async fn slash_rename_generates_editable_title_through_embedded_app_server()
-> color_eyre::Result<()> {
    let server = wiremock::MockServer::start().await;
    let user_message = "Fix the login timeout";
    let response = responses::mount_response_once(
        &server,
        responses::sse_response(responses::sse(vec![
            responses::ev_response_created("title-response"),
            responses::ev_assistant_message("title-message", r#"{"title":"Fix login timeout"}"#),
            responses::ev_completed("title-response"),
        ])),
    )
    .await;
    let codex_home = tempdir()?;
    let provider_id = "thread-title-test";
    std::fs::write(
        codex_home.path().join("config.toml"),
        format!(
            "model = \"gpt-5.2\"\n\
             model_provider = \"{provider_id}\"\n\n\
             [model_providers.{provider_id}]\n\
             name = \"Thread title test\"\n\
             base_url = \"{}/v1\"\n\
             wire_api = \"responses\"\n\
             request_max_retries = 0\n\
             stream_max_retries = 0\n",
            server.uri()
        ),
    )?;

    let mut app = make_test_app().await;
    let (event_tx, mut event_rx) = unbounded_channel();
    app.local_settings.tui.animations = false;
    app.app_event_tx = AppEventSender::new(event_tx);
    app.config.codex_home = codex_home.path().to_path_buf().abs();
    app.config.sqlite =
        codex_state::SqliteConfig::new_for_testing(codex_home.path().to_path_buf().abs());
    app.config.model = Some("gpt-5.2".to_string());
    app.config.model_provider_id = provider_id.to_string();
    app.config.model_provider = ModelProviderInfo {
        name: "Thread title test".to_string(),
        base_url: Some(format!("{}/v1", server.uri())),
        request_max_retries: Some(0),
        stream_max_retries: Some(0),
        ..ModelProviderInfo::default()
    };

    let mut tui = crate::tui::test_support::make_test_tui()?;
    let mut app_server = crate::start_embedded_app_server_for_picker(&app.config).await?;
    let started = app_server.start_thread(&app.config).await?;
    let thread_id = started.session.thread_id;
    app.replace_chat_widget_with_app_server_thread(
        &mut tui,
        started,
        ThreadAttachPresentation::SessionLineage,
        /*initial_user_message*/ None,
    )
    .await?;
    std::sync::Arc::make_mut(
        &mut app
            .ensure_thread_channel(thread_id)
            .store
            .lock()
            .await
            .turns,
    )
    .push(Turn {
        id: "existing-turn".to_string(),
        client_turn_id: None,
        root_turn_id: None,
        items: vec![ThreadItem::untimed(title_user_message(
            "user-message",
            user_message,
        ))],
        items_view: Default::default(),
        status: TurnStatus::Completed,
        error: None,
        started_at: None,
        completed_at: None,
        duration_ms: None,
    });
    while event_rx.try_recv().is_ok() {}

    app.handle_active_thread_event(
        &mut tui,
        &mut app_server,
        ThreadBufferedEvent::Notification(Box::new(ServerNotification::ItemCompleted(
            ItemCompletedNotification::new(
                thread_id.to_string(),
                "existing-turn".to_string(),
                title_user_message("user-message", user_message),
                /*started_at_ms*/ None,
                /*completed_at_ms*/ 0,
            ),
        ))),
    )
    .await?;
    assert_eq!(app.chat_widget.thread_display_name(), Some(user_message));
    assert_eq!(app.chat_widget.thread_name(), None);

    app.chat_widget.apply_external_edit("/rename".to_string());
    app.chat_widget
        .handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(render_bottom_popup(&app.chat_widget, /*width*/ 80).contains("Generating"));

    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            tokio::select! {
                Some(event) = event_rx.recv() => {
                    let finished = matches!(&event,
                        AppEvent::BackendCompletion { event, .. }
                            if matches!(event.as_ref(), AppEvent::ThreadNameSuggestionFinished { .. }));
                    app.handle_event(&mut tui, &mut app_server, event).await?;
                    if finished {
                        break;
                    }
                }
                Some(event) = app_server.next_event() => {
                    app.handle_backend_event(&app_server, event).await;
                }
            }
        }
        Ok::<_, color_eyre::Report>(())
    })
    .await??;

    let popup = render_bottom_popup(&app.chat_widget, /*width*/ 80);
    assert!(popup.contains("Fix login timeout"));
    assert!(!popup.contains("Generating a title suggestion"));
    assert_eq!(
        app_server
            .thread_read(thread_id, /*include_turns*/ false)
            .await?
            .name,
        None,
    );
    assert!(app.temporary_structured_requests.is_empty());
    assert!(app.pending_thread_name_suggestions.is_empty());

    let request = response.single_request();
    assert!(
        request
            .message_input_texts("user")
            .iter()
            .any(|prompt| prompt.contains(user_message))
    );

    app_server.shutdown().await?;
    Ok(())
}

#[test]
fn recent_conversation_messages_escape_markup_and_ignore_commentary() {
    let items = vec![
        title_user_message("user-1", "  Investigate <flaky> & slow tests  "),
        title_agent_message(
            "commentary",
            "Checking files",
            Some(MessagePhase::Commentary),
        ),
        title_user_message("user-2", "Fix > flaky tests"),
        title_agent_message(
            "answer",
            "  Tests now pass  ",
            Some(MessagePhase::FinalAnswer),
        ),
    ];

    assert_eq!(
        recent_conversation_messages(&items),
        Some(
            "<conversation>\n<message role=\"user\">Investigate &lt;flaky&gt; &amp; slow tests</message>\n<message role=\"user\">Fix &gt; flaky tests</message>\n<message role=\"assistant\">Tests now pass</message>\n</conversation>"
                .to_string()
        )
    );
}

#[test]
fn recent_conversation_messages_strip_ide_context_before_escaping() {
    let ide_context = "x".repeat(THREAD_TITLE_PROMPT_MAX_BYTES + 1);
    let user_message = format!(
        "# Context from my IDE setup:\n{ide_context}\n## My request for Codex:\n\nEarlier request\n## My request for Codex:\n  Fix <login> & retries  "
    );
    let items = vec![title_user_message("user-1", &user_message)];

    assert_eq!(
        recent_conversation_messages(&items),
        Some(
            "<conversation>\n<message role=\"user\">Fix &lt;login&gt; &amp; retries</message>\n</conversation>"
                .to_string()
        )
    );
}

#[test]
fn recent_conversation_messages_keep_only_the_latest_substantive_items() {
    let items = (0..THREAD_TITLE_RECENT_MESSAGES + 2)
        .map(|index| title_user_message(&index.to_string(), &format!("message-{index}")))
        .collect::<Vec<_>>();

    let expected_messages = (2..THREAD_TITLE_RECENT_MESSAGES + 2)
        .map(|index| format!("<message role=\"user\">message-{index}</message>"))
        .collect::<Vec<_>>()
        .join("\n");

    assert_eq!(
        recent_conversation_messages(&items),
        Some(format!(
            "<conversation>\n{expected_messages}\n</conversation>"
        ))
    );
}

#[test]
fn recent_conversation_messages_require_substantive_content() {
    assert_eq!(recent_conversation_messages(&[]), None);

    let items = vec![
        title_user_message("blank", " \n\t "),
        title_agent_message("commentary", "Thinking", Some(MessagePhase::Commentary)),
    ];

    assert_eq!(recent_conversation_messages(&items), None);
}

#[test]
fn recent_conversation_prompt_preserves_latest_user_request_and_complete_markup() {
    let items = vec![
        title_user_message("user", "Fix <authentication> & login regressions"),
        title_agent_message(
            "assistant",
            &format!("{}&<>", "🚀".repeat(THREAD_TITLE_PROMPT_MAX_BYTES)),
            Some(MessagePhase::FinalAnswer),
        ),
    ];
    let conversation = recent_conversation_messages(&items).expect("substantive conversation");
    let prompt = recent_conversation_thread_title_prompt(&conversation);

    assert!(prompt.len() <= THREAD_TITLE_PROMPT_MAX_BYTES);
    assert!(prompt.contains("<conversation>\n"));
    assert!(prompt.contains("</conversation>"));
    assert!(prompt.contains(
        "<message role=\"user\">Fix &lt;authentication&gt; &amp; login regressions</message>"
    ));
    assert!(prompt.contains("<message role=\"assistant\">"));
    assert_eq!(prompt.matches("<message role=").count(), 2);
    assert_eq!(prompt.matches("</message>").count(), 2);
}

#[test]
fn recent_conversation_prompt_never_splits_an_escaped_markup_entity() {
    let items = vec![title_user_message(
        "user",
        &"<&>".repeat(THREAD_TITLE_PROMPT_MAX_BYTES),
    )];
    let conversation = recent_conversation_messages(&items).expect("substantive conversation");
    let prompt = recent_conversation_thread_title_prompt(&conversation);

    assert!(prompt.len() <= THREAD_TITLE_PROMPT_MAX_BYTES);
    let text = conversation
        .strip_prefix("<conversation>\n<message role=\"user\">")
        .and_then(|text| text.strip_suffix("</message>\n</conversation>"))
        .expect("complete message markup");
    for fragment in text.split('&').skip(/*n*/ 1) {
        assert!(
            fragment.starts_with("lt;")
                || fragment.starts_with("gt;")
                || fragment.starts_with("amp;")
        );
    }
}

fn title_user_message(id: &str, text: &str) -> ThreadItemPayload {
    ThreadItemPayload::UserMessage {
        source_response_item_id: None,
        id: id.to_string(),
        client_id: None,
        content: vec![UserInput::Text {
            text: text.to_string(),
            text_elements: Vec::new(),
        }],
    }
}

fn title_agent_message(id: &str, text: &str, phase: Option<MessagePhase>) -> ThreadItemPayload {
    ThreadItemPayload::AgentMessage {
        file_environment: None,
        moderation: None,
        id: id.to_string(),
        text: text.to_string(),
        phase,
        memory_citation: None,
        delivery: None,
        questions: None,
    }
}
