//! Public history requests preserve bounded metadata loading, cursor ownership and retry settings.

use super::session_lifecycle_requests::recorded_params;
use super::session_lifecycle_requests::start_recording_app_server;
use super::*;
use crate::app_server_session::HistoryHydrationScope;
use crate::app_server_session::HistoryPage;
use crate::legacy_core::config::TerminalResizeReflowMaxRows;
use crate::pager_overlay::TranscriptHistoryState;
use crate::session_start::SessionStartAction;
use crate::session_start::SessionStartConfig;
use crate::session_start::SessionStartOutcome;
use crate::session_start::complete_session_start;
use crate::transcript_mode::TranscriptMode;
use app_test_support::create_fake_paginated_rollout;
use app_test_support::rollout_path;
use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::ThreadItemsListResponse;
use codex_app_server_protocol::ThreadReadParams;
use codex_app_server_protocol::ThreadResumeParams;
use codex_app_server_protocol::ThreadResumeResponse;
use codex_protocol::items::TurnItem;
use codex_protocol::items::UserMessageItem;
use codex_protocol::protocol::ItemCompletedEvent;
use codex_protocol::protocol::TurnCompleteEvent;
use codex_protocol::user_input::UserInput as CoreUserInput;
use codex_state::SqliteConfig;
use pretty_assertions::assert_eq;
use pretty_assertions::assert_ne;

async fn history_fixture(
    item_counts: &[usize],
    failed_turn: Option<usize>,
) -> Result<(Box<App>, tempfile::TempDir, SessionTarget)> {
    let mut app = make_test_app().await;
    let codex_home = tempdir()?;
    app.config.codex_home = codex_home.path().to_path_buf().abs();
    app.config.sqlite = SqliteConfig::new_for_testing(codex_home.path().abs());
    let filename_timestamp = "2026-01-02T00-00-00";
    let timestamp = "2026-01-02T00:00:00Z";
    let id = create_fake_paginated_rollout(
        codex_home.path(),
        filename_timestamp,
        timestamp,
        "history hydration",
        Some(app.config.model_provider_id.as_str()),
        /*git_info*/ None,
    )
    .map_err(|error| color_eyre::eyre::eyre!(error))?;
    let thread_id = ThreadId::from_string(&id)?;
    let path = rollout_path(codex_home.path(), filename_timestamp, &id);
    let mut records = std::fs::read_to_string(&path)?
        .lines()
        .take(/*n*/ 1)
        .map(serde_json::from_str::<serde_json::Value>)
        .collect::<Result<Vec<_>, _>>()?;
    for (index, count) in item_counts.iter().enumerate() {
        let turn_id = format!("turn-{index}");
        let mut events = vec![EventMsg::TurnStarted(TurnStartedEvent {
            turn_attribution: None,
            turn_id: turn_id.clone(),
            client_turn_id: None,
            root_turn_id: None,
            trace_id: None,
            started_at: None,
            model_context_window: None,
            collaboration_mode_kind: Default::default(),
        })];
        for item in 0..*count {
            events.push(EventMsg::ItemCompleted(ItemCompletedEvent {
                content_token_count: None,
                thread_id,
                turn_id: turn_id.clone(),
                started_at_ms: None,
                completed_at_ms: 1_767_312_000_000 + i64::try_from(index * 60_000 + item)?,
                item: TurnItem::UserMessage(UserMessageItem {
                    source_response_item_id: Some(codex_protocol::ResponseItemId::from_server(
                        format!("source-{index}-{item}"),
                    )),
                    id: format!("item-{index}-{item}"),
                    client_id: None,
                    content: vec![CoreUserInput::Text {
                        text: format!("prompt {index} {item}"),
                        text_elements: Vec::new(),
                    }],
                }),
            }));
        }
        events.push(EventMsg::TurnComplete(TurnCompleteEvent {
            client_turn_id: None,
            root_turn_id: None,
            turn_id,
            last_agent_message: None,
            error: (failed_turn == Some(index)).then(|| codex_protocol::protocol::ErrorEvent {
                message: "oldest zero-item failure".to_string(),
                codex_error_info: None,
                misalignment: None,
            }),
            started_at: None,
            completed_at: (failed_turn == Some(index)).then_some(1_767_312_000),
            duration_ms: None,
            time_to_first_token_ms: None,
        }));
        for event in events {
            records.push(serde_json::json!({
                "timestamp": timestamp, "ordinal": records.len(),
                "type": "event_msg", "payload": event,
            }));
        }
    }
    let contents = records
        .into_iter()
        .map(|record| record.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&path, format!("{contents}\n"))?;
    let target = SessionTarget {
        backend_id: crate::backend_id::BackendId::new(),
        path: Some(path),
        thread_id,
        cwd: None,
        history_mode: Some(codex_app_server_protocol::ThreadHistoryMode::Paginated),
    };
    Ok((app, codex_home, target))
}

#[tokio::test]
async fn history_hydration_metadata_tracks_missing_turns_and_stale_completions_keep_new_request()
-> Result<()> {
    let (mut app, _codex_home, target) =
        history_fixture(&[0, 1, 1, 1, 0, 1, 0, 0, 0, 0, 0, 0, 1], Some(0)).await?;
    app.local_settings.transcript_mode = TranscriptMode::Terminal;
    app.local_settings.tui.terminal_resize_reflow_max_rows = Some(1);
    let (mut server, requests, proxy) = start_recording_app_server(
        &app.config,
        /*blocked_thread_list*/ None,
        /*failed_thread_name*/ None,
    )
    .await?;
    // Resume materializes the hand-written rollout into the server's item projection.
    // Exclude turns so the explicit hydration below remains the only history load.
    let _: ThreadResumeResponse = server
        .request_handle()
        .request_typed(ClientRequest::ThreadResume {
            request_id: server.next_request_id(),
            params: ThreadResumeParams {
                thread_id: target.thread_id.to_string(),
                exclude_turns: true,
                ..ThreadResumeParams::default()
            },
        })
        .await?;
    let mut thread = server
        .thread_read(target.thread_id, /*include_turns*/ false)
        .await?;
    server
        .hydrate_initial_thread_history(
            &mut thread,
            /*turn_cursor*/ None,
            /*item_cursor*/ None,
            Some(&app.config),
            Some(&app.local_settings),
            HistoryHydrationScope::Initial,
        )
        .await?;
    assert_eq!(
        thread
            .turns
            .iter()
            .flat_map(|turn| &turn.items)
            .map(codex_app_server_protocol::ThreadItem::id)
            .collect::<Vec<_>>(),
        vec!["item-12-0"]
    );
    let old_cursor = server
        .begin_older_history_page(target.thread_id)
        .expect("older page");
    let page = old_cursor
        .load(
            &server.request_handle(),
            server.next_request_id(),
            target.thread_id,
            2,
        )
        .await?;
    let HistoryPage::Items(items) = server
        .apply_older_history_page(target.thread_id, &old_cursor, page, &mut thread.turns)
        .await?
    else {
        panic!("item content");
    };
    assert_eq!(
        items
            .iter()
            .map(|entry| entry.item.id())
            .collect::<Vec<_>>(),
        vec!["item-3-0", "item-5-0"]
    );
    assert_eq!(
        thread
            .turns
            .iter()
            .flat_map(|turn| &turn.items)
            .map(codex_app_server_protocol::ThreadItem::id)
            .collect::<Vec<_>>(),
        vec!["item-3-0", "item-5-0", "item-12-0"]
    );
    let metadata = recorded_params(&requests, "thread/turns/list");
    assert_eq!(
        metadata
            .iter()
            .map(|params| params["limit"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        vec![5, 2, 2, 1]
    );
    assert_eq!(
        recorded_params(&requests, "thread/read")
            .into_iter()
            .map(serde_json::from_value::<ThreadReadParams>)
            .collect::<Result<Vec<_>, _>>()?,
        vec![ThreadReadParams {
            thread_id: target.thread_id.to_string(),
            include_turns: false,
        }]
    );

    let cursor = server
        .begin_older_history_page(target.thread_id)
        .expect("next page");
    assert_ne!(old_cursor, cursor);
    let mut tui = crate::tui::test_support::make_test_tui()?;
    // The response is stale even when its thread is no longer displayed. Ignore its error first.
    app.ensure_thread_channel(target.thread_id);
    let owner = app
        .history_page_owner(&server, target.thread_id)
        .expect("history attachment");
    app.transcript_view.history = TranscriptHistoryState::LoadingOlder;
    for result in [
        Err("obsolete transport failure".to_string()),
        Ok(HistoryPage::Items(ThreadItemsListResponse {
            data: Vec::new(),
            next_cursor: None,
            backwards_cursor: None,
        })),
    ] {
        app.handle_older_history_page(
            &mut tui,
            &mut server,
            target.thread_id,
            &old_cursor,
            &owner,
            result,
        )
        .await?;
        assert!(server.is_older_history_page_pending(target.thread_id, &cursor));
        assert_eq!(
            app.transcript_view.history,
            TranscriptHistoryState::LoadingOlder
        );
    }
    // The last item page cannot discover an older turn with no items. Its independent
    // metadata frontier must stay traversable after item exhaustion.
    let page = cursor
        .load(
            &server.request_handle(),
            server.next_request_id(),
            target.thread_id,
            100,
        )
        .await?;
    let HistoryPage::Items(items) = server
        .apply_older_history_page(target.thread_id, &cursor, page, &mut thread.turns)
        .await?
    else {
        panic!("remaining item page");
    };
    assert_eq!(
        items
            .iter()
            .map(|entry| entry.item.id())
            .collect::<Vec<_>>(),
        vec!["item-1-0", "item-2-0"]
    );
    assert!(!thread.turns.iter().any(|turn| turn.id == "turn-0"));
    assert!(server.has_older_history(target.thread_id));
    let cursor = server
        .begin_older_history_page(target.thread_id)
        .expect("metadata frontier");
    assert!(matches!(&cursor, HistoryPage::Turns(_)));
    let page = cursor
        .load(
            &server.request_handle(),
            server.next_request_id(),
            target.thread_id,
            1,
        )
        .await?;
    let HistoryPage::Turns(admitted) = server
        .apply_older_history_page(target.thread_id, &cursor, page, &mut thread.turns)
        .await?
    else {
        panic!("metadata admission");
    };
    assert_eq!(admitted.len(), 1);
    assert_eq!(admitted[0].id, "turn-0");
    assert!(admitted[0].items.is_empty());
    assert_eq!(
        admitted[0].status,
        codex_app_server_protocol::TurnStatus::Failed
    );
    assert_eq!(
        admitted[0].error.as_ref().unwrap().message,
        "oldest zero-item failure"
    );
    assert_eq!(admitted[0].completed_at, Some(1_767_312_000));
    assert!(!server.has_older_history(target.thread_id));
    assert_eq!(thread.turns.first().unwrap().id, "turn-0");

    // Initial load and subsequent pages must retain producer clocks through the
    // real history-cell admission path; the turns themselves have no timestamps.
    app.chat_widget.handle_thread_session(test_thread_session(
        target.thread_id,
        app.config.cwd.to_path_buf(),
    ));
    let cells = crate::thread_transcript::thread_to_transcript_cells(
        thread.clone(),
        crate::thread_transcript::RawReasoningVisibility::Hidden,
        Some(&app.config),
        &|_| crate::multi_agents::AgentMetadata::default(),
        crate::history_cell::ImagePathOrigin::Local,
    );
    for cell in cells {
        if let Some(user) = cell
            .as_any()
            .downcast_ref::<history_cell::UserHistoryCell>()
        {
            assert!(user.timestamp.is_none());
            app.handle_event(
                &mut tui,
                &mut server,
                AppEvent::InsertHistoryCell(Box::new(user.clone())),
            )
            .await?;
        }
    }
    assert_eq!(
        app.transcript_cells
            .iter()
            .filter_map(|cell| cell
                .as_any()
                .downcast_ref::<history_cell::UserHistoryCell>())
            .map(HistoryCell::transcript_timestamp)
            .collect::<Vec<_>>(),
        [1, 2, 3, 5, 12]
            .into_iter()
            .map(|index| history_cell::HistoryTimestamp::from_millis(
                1_767_312_000_000 + index * 60_000
            ))
            .collect::<Vec<_>>(),
    );
    server
        .hydrate_initial_thread_history(
            &mut thread,
            None,
            None,
            Some(&app.config),
            Some(&app.local_settings),
            HistoryHydrationScope::Complete,
        )
        .await?;
    assert_eq!(thread.turns.first().unwrap(), &admitted[0]);
    assert_eq!(
        thread
            .turns
            .iter()
            .filter(|turn| !turn.items.is_empty())
            .map(|turn| turn.id.as_str())
            .collect::<Vec<_>>(),
        ["turn-1", "turn-2", "turn-3", "turn-5", "turn-12"]
    );
    assert!(!server.has_older_history(target.thread_id));
    server.shutdown().await?;
    proxy.await??;
    Ok(())
}

#[tokio::test]
async fn history_hydration_archived_retry_uses_first_attempt_runtime_settings() -> Result<()> {
    for action in [
        SessionStartAction::Resume(
            crate::app_server_session::ResumeModelSettings::RestoreFromThread,
            crate::resume_permissions::ResumePermissions::default(),
        ),
        SessionStartAction::Fork(crate::app_server_session::ForkPermissionMode::InheritSaved),
    ] {
        for mode in [TranscriptMode::Terminal, TranscriptMode::Owned] {
            let (mut app, codex_home, mut target) = history_fixture(&[500], None).await?;
            app.config.tui_fullscreen_transcript = !mode.is_owned();
            app.config.tui_alternate_screen = codex_config::types::AltScreenMode::Always;
            app.config.terminal_resize_reflow.max_rows = TerminalResizeReflowMaxRows::Limit(1);
            app.local_settings = crate::local_settings::LocalSettings::from(&app.config);
            app.local_settings.transcript_mode = mode;
            let active_path = target.path.take().unwrap();
            let archived = codex_home.path().join("archived_sessions");
            std::fs::create_dir_all(&archived)?;
            let path = archived.join(active_path.file_name().unwrap());
            std::fs::rename(active_path, &path)?;
            target.path = Some(path);
            let (mut server, requests, proxy) = start_recording_app_server(
                &app.config,
                /*blocked_thread_list*/ None,
                /*failed_thread_name*/ None,
            )
            .await?;
            let initial = match action.clone() {
                SessionStartAction::Resume(settings, _) => {
                    server
                        .resume_thread(
                            &app.local_settings,
                            app.config.clone(),
                            target.thread_id,
                            settings,
                        )
                        .await
                }
                SessionStartAction::Fork(permission) => {
                    server
                        .fork_thread_with_permission_mode(
                            &app.local_settings,
                            app.config.clone(),
                            target.thread_id,
                            permission,
                        )
                        .await
                }
            };
            assert!(initial.is_err());
            target.backend_id = server.backend_id();
            let outcome = complete_session_start(
                &mut server,
                SessionStartConfig {
                    config: &app.config,
                    local_settings: &app.local_settings,
                },
                &target,
                action.clone(),
                initial,
                async || Ok(crate::unarchive_prompt::UnarchiveChoice::Unarchive),
            )
            .await?;
            let SessionStartOutcome::Started(started) = outcome else {
                panic!("retry starts session")
            };
            let count = started
                .turns
                .iter()
                .map(|turn| turn.items.len())
                .sum::<usize>();
            if mode.is_owned() {
                assert!(count > 1, "owned retry must use viewport budget");
            } else {
                assert_eq!(count, 1);
            }
            assert!(server.has_older_history(started.session.thread_id));
            let item_requests = recorded_params(&requests, "thread/items/list");
            let initial_limit = item_requests[0]["limit"].as_u64().unwrap();
            assert_eq!(initial_limit == 1, !mode.is_owned());
            assert_eq!(recorded_params(&requests, "thread/unarchive").len(), 1);
            server.shutdown().await?;
            proxy.await??;
        }
    }
    Ok(())
}

#[tokio::test]
async fn complete_transcript_includes_error_from_an_older_zero_item_turn() -> Result<()> {
    use crate::app::agents_overview::tests::overview_thread;
    use crate::app::transcript_export::load_export_transcript;
    use crate::thread_transcript::RawReasoningVisibility::Hidden;
    use crate::thread_transcript::load_session_transcript;
    use codex_app_server_protocol::ThreadItemsListCursor::Opaque;
    use codex_app_server_protocol::ThreadStatus::Idle;
    use codex_app_server_protocol::ThreadTurnsListTurn;
    use serde_json::json;

    let id = ThreadId::new();
    let mut thread = overview_thread(id, /*parent_thread_id*/ None, "Remote", Idle);
    thread.history_mode = codex_app_server_protocol::ThreadHistoryMode::Paginated;
    let failure = "offline failure with no items";
    let recent = json!({
        "id": "recent", "status": "failed", "itemsView": "notLoaded", "items": [],
        "error": {"message": "recent failure"}
    });
    let middle = ThreadTurnsListTurn::from(test_turn("middle", TurnStatus::Completed, vec![]));
    let prior = json!({"type": "agentMessage", "id": "prior", "text": "older answer"});
    let answer = json!({"type": "agentMessage", "id": "item", "text": "exported answer"});
    let failed = json!({
        "id": "older", "status": "failed", "itemsView": "notLoaded", "items": [],
        "error": {"message": failure}
    });
    let (mut server, mut commands, _transport) =
        crate::app::tests::scripted_server::scripted_server(crate::ThreadParamsMode::Remote)
            .await?;
    let service = tokio::spawn(async move {
        let mut turn_pages = Vec::new();
        let mut item_pages = Vec::new();
        while let Some(command) = commands.recv().await {
            let request = command.request;
            let response = match *request {
                ClientRequest::ThreadRead { .. } => json!({"thread": thread}),
                ClientRequest::ThreadTurnsList { params, .. } => {
                    let page = match params.cursor.as_deref() {
                        None => json!({"data": [recent], "nextCursor": "overlap"}),
                        Some("overlap") => json!({"data": [recent], "nextCursor": "middle"}),
                        Some("middle") => json!({"data": [middle], "nextCursor": "older"}),
                        Some("older") => json!({"data": [failed], "nextCursor": null}),
                        other => panic!("unexpected metadata cursor {other:?}"),
                    };
                    turn_pages.push((params.cursor, params.limit));
                    page
                }
                ClientRequest::ThreadItemsList { params, .. } => {
                    item_pages.push(params.cursor.clone());
                    match params.cursor {
                        None => json!({"data": [
                        {"turnId": "recent", "item": answer}, {"turnId": "middle", "item": prior}
                    ], "nextCursor": "end"}),
                        Some(Opaque(cursor)) if cursor == "end" => {
                            json!({"data": [], "nextCursor": "prior"})
                        }
                        Some(Opaque(cursor)) if cursor == "prior" => {
                            json!({"data": [{"turnId": "middle", "item": {
                            "type":"agentMessage", "id":"first", "text":"first answer"
                        }}], "nextCursor": null})
                        }
                        other => panic!("unexpected item cursor {other:?}"),
                    }
                }
                _ => panic!("unexpected request"),
            };
            command.response.send(Ok(Ok(response))).unwrap();
        }
        (turn_pages, item_pages)
    });
    let cells = load_session_transcript(
        &mut server,
        id,
        Hidden,
        /*config*/ None,
        &|_| Default::default(),
        crate::history_cell::ImagePathOrigin::Remote,
    )
    .await?;
    let rendered = lines_to_single_string(&cells[0].display_lines(/*width*/ 80));
    insta::assert_snapshot!(rendered, @"■ offline failure with no items");
    assert_eq!(cells.len(), 5);
    for (cell, expected) in cells[1..].iter().zip([
        "first answer",
        "older answer",
        "exported answer",
        "recent failure",
    ]) {
        assert!(lines_to_single_string(&cell.display_lines(/*width*/ 80)).contains(expected));
    }
    let exported = load_export_transcript(
        &server.request_handle(),
        id,
        Hidden,
        /*config*/ None,
        vec![],
        &|_| Default::default(),
        &|| {},
        crate::history_cell::ImagePathOrigin::Remote,
    )
    .await
    .expect("export history");
    assert_eq!(exported.len(), 3);
    for (cell, expected) in exported
        .iter()
        .zip(["first answer", "older answer", "exported answer"])
    {
        assert!(lines_to_single_string(&cell.raw_lines()).contains(expected));
    }
    drop(server);
    let (turn_pages, item_pages) = service.await?;
    assert_eq!(
        item_pages,
        [
            None,
            Some(Opaque("end".into())),
            Some(Opaque("prior".into())),
            None,
            Some(Opaque("end".into())),
            Some(Opaque("prior".into()))
        ]
    );
    assert_eq!(
        turn_pages,
        [
            (None, Some(5)),
            (Some("overlap".into()), Some(1)),
            (Some("middle".into()), Some(1)),
            (Some("older".into()), Some(100)),
            (None, Some(5)),
            (Some("overlap".into()), Some(1)),
            (Some("middle".into()), Some(1)),
            (Some("older".into()), Some(100)),
        ]
    );
    Ok(())
}
