//! Covers the model request sent by a real TUI side-chat fork after a completed parent turn.

#![cfg(test)]

use super::*;
use crate::app::session_lifecycle::ThreadAttachPresentation;
use crate::app_server_session::SideChatStorage;
use crate::sidebar_chooser::side_chat_label;
use codex_app_server_client::AppServerEvent;
use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::ThreadItemPayload;
use codex_app_server_protocol::TurnStartParams;
use codex_app_server_protocol::TurnStartResponse;
use codex_protocol::step_admission::ArrivalSource;
use core_test_support::responses;
use pretty_assertions::assert_eq;
use serde_json::json;

/// Captures one real model request and waits until its turn can be inherited by a fork.
pub(super) async fn ask(
    server: &mut AppServerSession,
    model: &wiremock::MockServer,
    thread: ThreadId,
    text: &str,
) -> Result<(responses::ResponsesRequest, Vec<ArrivalSource>)> {
    let response_id = uuid::Uuid::new_v4().to_string();
    let item_id = format!("reply-{response_id}");
    let mock = responses::mount_sse_once(
        model,
        responses::sse(vec![
            responses::ev_assistant_message(&item_id, "Answer"),
            responses::ev_completed(&response_id),
        ]),
    )
    .await;
    let request_id = server.next_request_id();
    let _: TurnStartResponse = server
        .request_handle()
        .request_typed(ClientRequest::TurnStart {
            request_id,
            params: TurnStartParams {
                thread_id: thread.to_string(),
                input: vec![UserInput::Text {
                    text: text.to_owned(),
                    text_elements: Vec::new(),
                }],
                ..Default::default()
            },
        })
        .await?;
    let mut arrivals = Vec::new();
    loop {
        let event = server.next_event().await.expect("connected app-server");
        let AppServerEvent::ServerNotification(n) = event.event else {
            continue;
        };
        match n.as_ref() {
            ServerNotification::ItemCompleted(done) if done.thread_id == thread.to_string() => {
                if let ThreadItemPayload::Arrival(row) = &done.item.payload {
                    arrivals.push(row.source.clone());
                }
            }
            ServerNotification::TurnCompleted(t) if t.thread_id == thread.to_string() => {
                return Ok((mock.single_request(), arrivals));
            }
            _ => {}
        }
    }
}

#[tokio::test]
async fn temporary_side_chat_sends_policy_on_its_first_request() -> Result<()> {
    check_side_chat_first_request(SideChatStorage::Temporary).await
}

#[tokio::test]
async fn saved_side_chats_preserve_the_parent_prefix_and_retire_persistent_mode() -> Result<()> {
    check_side_chat_first_request(SideChatStorage::Attached).await
}

async fn check_side_chat_first_request(storage: SideChatStorage) -> Result<()> {
    let mut app = make_test_app().await;
    let model = responses::start_mock_server().await;
    let mut info = codex_models_manager::model_info::model_info_from_slug("mock-model");
    info.supports_reasoning_effort_updates = true;
    info.use_responses_lite = true;
    info.default_reasoning_level = Some(ReasoningEffortConfig::Low);
    let catalog = app.config.codex_home.as_path().join("catalog.json");
    std::fs::write(&catalog, serde_json::to_vec(&json!({"models": [info]}))?)?;
    app_test_support::MockResponsesConfig::new(&model.uri())
        .with_model("custom/mock-model")
        .with_provider_name("OpenAI")
        .with_provider_config(
            "supports_websockets = false\ncapabilities = { remote_compaction = 'unsupported' }",
        )
        .with_root_config(&format!("model_catalog_json = {catalog:?}"))
        .with_root_config("model_reasoning_effort = 'persistent'")
        .write(&app.config.codex_home)?;
    app.config = app
        .rebuild_config_for_cwd(app.config.cwd.to_path_buf())
        .await?;
    let mut server = crate::start_embedded_app_server_for_picker(&app.config).await?;
    let started = server.start_thread(&app.config).await?;
    let parent = started.session.thread_id;
    let mut tui = crate::tui::test_support::make_test_tui()?;
    app.replace_chat_widget_with_app_server_thread(
        &mut tui,
        started,
        ThreadAttachPresentation::SessionLineage,
        /*initial_user_message*/ None,
    )
    .await?;
    let (parent_request, _) = ask(&mut server, &model, parent, "Parent question").await?;
    assert!(
        parent_request
            .message_input_texts("developer")
            .iter()
            .any(|text| text.starts_with("<persistent_mode>"))
    );

    let prepared = server
        .prepare_side_thread(
            crate::app_server_session::session_preparation::RequestPolicy::Unbounded,
            &app.local_settings,
            app.side_fork_config(),
            /*parent_permissions*/ None,
            parent,
            None,
        )
        .with_storage(storage)
        .run()
        .await;
    assert_eq!(prepared.observations.side_storage, Some(storage));
    server.apply_session_observations(prepared.observations)?;
    let fork = prepared.result?;
    assert_eq!(fork.session.reasoning_effort, None);
    let (child, arrivals) =
        ask(&mut server, &model, fork.session.thread_id, "Side question").await?;
    assert_eq!(child.body_json()["reasoning"]["effort"], "disabled");
    assert!(child.input().starts_with(&parent_request.input()));
    assert_eq!(
        child.inputs_of_type("configuration_update"),
        vec![json!({"type": "configuration_update", "reasoning": {"effort": "low"}})]
    );
    let instructions = child.message_input_texts("developer");
    assert!(instructions.iter().any(|text| {
        text.contains("The previously provided persistent-mode instructions no longer apply.")
    }));
    let policy = child
        .message_input_texts("developer")
        .into_iter()
        .find(|text| text.contains(&storage.policy().instructions(None)))
        .unwrap_or_else(|| {
            panic!(
                "first child request must contain the side-chat developer policy: {:?}",
                child.message_input_texts("developer")
            )
        });
    if storage == SideChatStorage::Temporary {
        assert!(policy.contains("Scheduled updates"));
        assert!(policy.contains("main conversation without calling create_worktree"));
    }
    let boundary = child
        .message_input_texts("user")
        .into_iter()
        .find(|text| text.starts_with("Side conversation boundary."))
        .expect("side-chat boundary");
    let expected = ArrivalSource::Captured {
        blocks: vec![policy, boundary.clone()],
    };
    assert_eq!(arrivals.iter().filter(|row| **row == expected).count(), 1);

    if storage == SideChatStorage::Attached {
        ask(&mut server, &model, parent, "Later parent work").await?;
        // The user may quote the exact delimiter. Only the original is local.
        ask(&mut server, &model, fork.session.thread_id, &boundary).await?;
        // Exercise an actual compaction: its replacement can retain the
        // user-role boundary separately from the developer policy.
        let summary = responses::mount_sse_once(
            &model,
            responses::sse(vec![
                responses::ev_assistant_message("summary", "Compact summary"),
                responses::ev_completed("compacted"),
            ]),
        )
        .await;
        let side_id = fork.session.thread_id.to_string();
        let request_id = server.next_request_id();
        let _: codex_app_server_protocol::ThreadCompactStartResponse = server
            .request_handle()
            .request_typed(ClientRequest::ThreadCompactStart {
                request_id,
                params: codex_app_server_protocol::ThreadCompactStartParams {
                    thread_id: side_id.clone(),
                },
            })
            .await?;
        time::timeout(Duration::from_secs(12), async {
            while let Some(event) = server.next_event().await {
                if let AppServerEvent::ServerNotification(n) = event.event
                    && let ServerNotification::TurnCompleted(turn) = n.as_ref()
                    && turn.thread_id == side_id
                {
                    assert_eq!(
                        turn.turn.status,
                        codex_app_server_protocol::TurnStatus::Completed,
                        "{:?}",
                        turn.turn.error
                    );
                    break;
                }
            }
        })
        .await?;
        assert_eq!(summary.requests().len(), 1);
        let (follow_up, _) = ask(
            &mut server,
            &model,
            fork.session.thread_id,
            "Follow up on the aside",
        )
        .await?;
        assert!(
            follow_up
                .message_input_texts("user")
                .iter()
                .any(|s| s.contains("Compact summary"))
        );
        let prepared = server
            .prepare_fork_thread(
                crate::app_server_session::session_preparation::RequestPolicy::Unbounded,
                &app.local_settings,
                app.config.clone(),
                /*workspace_roots*/ None,
                fork.session.thread_id,
                /*last_turn_id*/ None,
                /*before_turn_id*/ None,
                /*selected_profile*/ None,
                Some(crate::app_server_session::ForkArgument::Reason(
                    "Continue here".into(),
                )),
            )
            .run()
            .await;
        server.apply_session_observations(prepared.observations)?;
        let promoted = prepared.result?.session;
        assert_eq!(promoted.forked_from_id, Some(fork.session.thread_id));
        let saved = server
            .thread_read(promoted.thread_id, /*include_turns*/ false)
            .await?;
        assert!(!saved.ephemeral);
        assert_eq!(saved.attached_to_thread_id, None);
        for prompt in ["First independent prompt", "After reopening"] {
            if prompt == "After reopening" {
                server.thread_delete(fork.session.thread_id).await?;
                server.shutdown().await?;
                server = crate::start_embedded_app_server_for_picker(&app.config).await?;
                server
                    .resume_thread(
                        &app.local_settings,
                        app.config.clone(),
                        promoted.thread_id,
                        crate::app_server_session::ResumeModelSettings::RestoreFromThread,
                    )
                    .await?;
            }
            let (request, _) = ask(&mut server, &model, promoted.thread_id, prompt).await?;
            let users = request.message_input_texts("user");
            assert!(users.iter().any(|s| s.contains("Compact summary")));
            for expected in [
                "Parent question",
                "Side question",
                "Follow up on the aside",
                "Continue here",
            ] {
                assert_eq!(
                    users.iter().filter(|text| text.contains(expected)).count(),
                    1,
                    "{users:?}"
                );
            }
            assert!(!users.iter().any(|s| s.contains("Later parent work")));
            assert_eq!(users.iter().filter(|s| **s == boundary).count(), 1);
            assert!(
                !request
                    .message_input_texts("developer")
                    .iter()
                    .any(|s| s.contains("You are in a side conversation"))
            );
        }
    }

    // A resumed parent can have no saved effort even when config.toml selects Persistent.
    app.chat_widget.set_reasoning_effort(/*effort*/ None);
    let unset = server
        .prepare_side_thread(
            crate::app_server_session::session_preparation::RequestPolicy::Unbounded,
            &app.local_settings,
            app.side_fork_config(),
            /*parent_permissions*/ None,
            parent,
            None,
        )
        .with_storage(storage)
        .run()
        .await;
    server.apply_session_observations(unset.observations)?;
    assert_eq!(unset.result?.session.reasoning_effort, None);
    server.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saved_side_chat_keeps_its_name_and_uses_the_first_direct_input_for_its_label() -> Result<()>
{
    let question = "Why is CI failing on Windows?";
    let pixel = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==";
    let image = crate::chatwidget::UserMessage {
        remote_image_urls: vec![pixel.into()],
        .."".into()
    };
    for (message, label, workspace) in
        [(question.into(), question, false), (image, "[Image]", true)]
    {
        let (mut app, mut events, _ops) = make_test_app_with_channels().await;
        let model = responses::start_mock_server().await;
        let settings = app_test_support::MockResponsesConfig::new(&model.uri());
        if workspace {
            settings.enable_feature(Feature::TuiWorkspace)
        } else {
            settings
        }
        .write(&app.config.codex_home)?;
        app.config = app
            .rebuild_config_for_cwd(app.config.cwd.to_path_buf())
            .await?;
        let mut server = crate::start_embedded_app_server_for_picker(&app.config).await?;
        let started = server.start_thread(&app.config).await?;
        let parent = started.session.thread_id;
        ask(&mut server, &model, parent, "Prepare a release").await?;
        server
            .thread_set_name(parent, "Release plan".into())
            .await?;
        app.enqueue_primary_thread_session(started.session, started.turns)
            .await?;
        if workspace {
            enable_side_retention(&mut app)?;
        }
        let mut tui = crate::tui::test_support::make_test_tui()?;
        tui.set_owned_screen(/*owned*/ true)?;
        let direct_turn = responses::mount_response_handler(&model, |_| {
            responses::sse_response(responses::sse(vec![
                responses::ev_assistant_message("reply", "Answer"),
                responses::ev_completed("done"),
            ]))
        })
        .await;
        Box::pin(app.handle_start_side(
            &mut tui,
            &mut server,
            parent,
            Some(message),
            crate::app_event::SideStartMode::New,
        ))
        .await?;

        time::timeout(Duration::from_secs(15), async {
            let mut child_finished = false;
            while !child_finished || !app.server_operations.is_empty() {
                tokio::select! {
                    Some(event) = events.recv() => {
                        boxed_future!(app.handle_event(&mut tui, &mut server, event)).await?;
                    }
                    Some(completion) = app.server_operations.control_rx.recv() => {
                        Box::pin(app.handle_server_completion(&mut tui, &mut server, completion)).await?;
                    }
                    Some(completion) = app.thread_delivery.completion_rx.recv() => {
                        app.handle_local_thread_completion(&mut server, completion).await?;
                    }
                    Some(event) = server.next_event() => {
                        if let AppServerEvent::ServerNotification(n) = &event.event
                            && let ServerNotification::TurnCompleted(turn) = n.as_ref()
                            && app.side_thread_for_parent(parent)
                                .is_some_and(|id| id.to_string() == turn.thread_id)
                        {
                            child_finished = true;
                        }
                        app.handle_backend_event(&server, event).await;
                    }
                }
            }
            Ok::<_, color_eyre::Report>(())
        })
        .await??;
        let saved = server.list_saved_side_chats(parent).await?;
        let [child] = saved.as_slice() else {
            panic!("expected one saved side chat")
        };
        assert_eq!(side_chat_label(child), Some(label));
        assert_eq!(direct_turn.requests().len(), 1, "no auxiliary title turn");
        let child_id = child.id;
        let fork = server
            .thread_read(child_id, /*include_turns*/ false)
            .await?;
        assert!(
            fork.name
                .as_deref()
                .is_some_and(|name| name.starts_with("Release plan_fork_")),
            "retained side chat keeps its allocated fork name"
        );

        app.rename_thread(&mut server, child_id, "Side follow-up".into(), Vec::new());
        Box::pin(app.settle_turn_submissions(&mut server)).await?;
        let saved = server.list_saved_side_chats(parent).await?;
        let [child] = saved.as_slice() else {
            panic!("expected one saved side chat")
        };
        assert_eq!(side_chat_label(child), Some("Side follow-up"));
        let root = server.thread_read(parent, /*include_turns*/ false).await?;
        assert_eq!(root.name.as_deref(), Some("Release plan"));
        if workspace {
            app.drain_active_thread_events(&mut tui).await?;
            drain_app_events(&mut app, &mut tui, &mut server, &mut events).await?;
            assert_eq!(app.chat_widget.thread_id(), Some(child_id));
            app.chat_widget
                .dispatch_command(crate::slash_command::SlashCommand::Fork);
            drain_app_events(&mut app, &mut tui, &mut server, &mut events).await?;
            app.settle_navigation(&mut tui, &mut server).await?;
            let id = app
                .current_displayed_thread_id()
                .expect("new independent chat");
            assert_ne!(id, child_id);
            let independent = server.thread_read(id, /*include_turns*/ false).await?;
            assert_eq!(independent.forked_from_id, Some(child_id.to_string()));
            assert_eq!(independent.attached_to_thread_id, None);
            assert_eq!(app.active_side_parent_thread_id(), None);
            assert_eq!(server.list_saved_side_chats(parent).await?.len(), 1);
        } else {
            // Closing a fullscreen aside drops its live view only. Reopen it
            // through the real Agents key path without a workspace or sidebar.
            assert!(!app.side_retention_enabled(&tui));
            app.select_agent_thread_and_discard_side(&mut tui, &mut server, parent)
                .await?;
            app.settle_navigation(&mut tui, &mut server).await?;
            assert_eq!(app.current_displayed_thread_id(), Some(parent));
            assert!(!app.side_threads.contains_key(&child_id));
            drain_app_events(&mut app, &mut tui, &mut server, &mut events).await?;
            // Exercise the startup picker's parent-resume path, not just the
            // fast path where the right parent is already on screen.
            server.shutdown().await?;
            server = crate::start_embedded_app_server_for_picker(&app.config).await?;
            let config = app.config.clone();
            let (mut app, mut events, _ops) = make_test_app_with_channels().await;
            app.config = config;
            app.startup_history_input = Some(
                crate::app::thread_browser::startup_input::StartupHistoryInput::new(
                    None,
                    Vec::new(),
                    None,
                    None,
                ),
            );
            app.agents_overview.backends.active = Some(server.backend_id());
            app.agents_overview.threads.insert(parent, Some(root));
            app.open_agents_overview(&server);
            assert_eq!(
                app.browser_thread_selected().map(|key| key.thread_id),
                Some(parent)
            );
            for expand in [true, false, true] {
                app.chat_widget.handle_key_event(KeyCode::Char('b').into());
                time::timeout(Duration::from_secs(5), async {
                    while app.agents_overview.visible_thread_ids().contains(&child_id) != expand {
                        let event = events.recv().await.expect("Agents event");
                        boxed_future!(app.handle_event(&mut tui, &mut server, event)).await?;
                    }
                    Ok::<_, color_eyre::Report>(())
                })
                .await??;
                assert_eq!(
                    app.browser_thread_selected().map(|key| key.thread_id),
                    Some(parent)
                );
                let frame = render_bottom_popup(&app.chat_widget, 100);
                assert_eq!(frame.contains("↳ btw · Side follow-up"), expand, "{frame}");
                if expand {
                    app.chat_widget.handle_key_event(KeyCode::Down.into());
                    assert_eq!(
                        app.browser_thread_selected().map(|key| key.thread_id),
                        Some(child_id)
                    );
                }
            }
            app.chat_widget.handle_key_event(KeyCode::Enter.into());
            drain_app_events(&mut app, &mut tui, &mut server, &mut events).await?;
            app.settle_navigation(&mut tui, &mut server).await?;
            assert_eq!(
                app.current_displayed_thread_id(),
                Some(parent),
                "{}",
                render_bottom_popup(&app.chat_widget, 100)
            );
            assert!(app.startup_history_input.is_none());
            time::timeout(Duration::from_secs(5), async {
                while app.current_displayed_thread_id() != Some(child_id) {
                    let event = app
                        .saved_openings
                        .next_event(&mut events)
                        .await
                        .expect("side attachment");
                    boxed_future!(app.handle_event(&mut tui, &mut server, event)).await?;
                }
                Ok::<_, color_eyre::Report>(())
            })
            .await??;
            assert_eq!(app.active_side_parent_thread_id(), Some(parent));
            app.chat_widget
                .dispatch_command(crate::slash_command::SlashCommand::Delete);
            drain_app_events(&mut app, &mut tui, &mut server, &mut events).await?;
            let confirmation = render_bottom_popup(&app.chat_widget, 100);
            assert!(
                confirmation.contains("Delete side chat and return to parent"),
                "{confirmation}"
            );
            app.chat_widget.handle_key_event(KeyCode::Down.into());
            app.chat_widget.handle_key_event(KeyCode::Enter.into());
            time::timeout(Duration::from_secs(5), async {
                while app.side_threads.contains_key(&child_id) {
                    let event = events.recv().await.expect("side deletion");
                    boxed_future!(app.handle_event(&mut tui, &mut server, event)).await?;
                }
                Ok::<_, color_eyre::Report>(())
            })
            .await??;
            assert_eq!(app.current_displayed_thread_id(), Some(parent));
            assert!(server.list_saved_side_chats(parent).await?.is_empty());
            assert!(
                server
                    .thread_read(child_id, /*include_turns*/ false)
                    .await
                    .is_err()
            );
            assert_eq!(
                server
                    .thread_read(parent, /*include_turns*/ false)
                    .await?
                    .name
                    .as_deref(),
                Some("Release plan")
            );
        }
        assert_eq!(direct_turn.requests().len(), 1);
        server.shutdown().await?;
    }
    Ok(())
}
