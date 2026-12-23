//! Browser gestures act on a paged projection until Escape checks it out or Enter prepares an
//! edit. Switching branches does not rewrite the last-chat destination.

use codex_protocol::ThreadId;
use color_eyre::eyre::Result;
use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::KeyModifiers;
use pretty_assertions::assert_eq;
use ratatui::layout::Size;
use tokio::sync::mpsc::UnboundedReceiver;

use crate::app::App;
use crate::app::owned_transcript::tests::attach_thread;
use crate::app::owned_transcript::tests::buffer_text;
use crate::app::tests::make_test_app_with_channels;
use crate::app_event::AppEvent;
use crate::app_server_session::AppServerSession;
use crate::app_server_session::HistoryCursor;
use crate::custom_terminal::test_support::last_rendered_buffer;
use crate::pager_overlay::TranscriptHistoryState;
use crate::tui::Tui;
use crate::tui::TuiEvent;

const SIZE: Size = Size::new(/*width*/ 80, /*height*/ 14);
const REWIND: KeyEvent = KeyEvent::new(KeyCode::Char('z'), KeyModifiers::ALT);

/// One key, then the rewind inputs it queued, then a frame: the live loop's order. Returns the
/// other events the key sent.
async fn press(
    app: &mut App,
    tui: &mut Tui,
    server: &mut AppServerSession,
    events: &mut UnboundedReceiver<AppEvent>,
    key: KeyEvent,
) -> Result<Vec<AppEvent>> {
    app.handle_tui_event(tui, server, TuiEvent::Key(key))
        .await?;
    let mut others = Vec::new();
    while let Ok(event) = events.try_recv() {
        if matches!(event, AppEvent::Rewind(_)) {
            Box::pin(app.handle_event(tui, server, event)).await?;
        } else {
            others.push(event);
        }
    }
    app.render_owned_transcript(tui, SIZE)?;
    Ok(others)
}

/// The rows painted selected, each of which must be selected edge to edge.
fn highlighted(tui: &Tui) -> Vec<String> {
    let buffer = last_rendered_buffer(&tui.terminal);
    let selection = crate::style::selection_style();
    let selected = |cell: &ratatui::buffer::Cell| {
        selection.fg == Some(cell.fg)
            && selection.bg == Some(cell.bg)
            && cell.modifier.contains(selection.add_modifier)
    };
    buffer
        .content
        .chunks(usize::from(buffer.area.width))
        .filter(|row| row.iter().any(selected))
        .map(|row| {
            assert!(row.iter().all(selected), "a partly selected row");
            let text: String = row.iter().map(ratatui::buffer::Cell::symbol).collect();
            text.trim().to_owned()
        })
        .collect()
}

/// The dialogue lens's rows for the prompt `text`.
fn block(text: &str) -> Vec<String> {
    vec!["▽  User".to_owned(), format!("(   {text}")]
}

// The server's newest admitted leaf differs from the leaf checked out on Escape. Keep the
// wire witnessed: rendering another leaf is not permission to checkout or edit it.
#[tokio::test]
async fn rewind_moves_anchors_and_edits_without_confusing_checkout_with_recency() -> Result<()> {
    Box::pin(rewind_branch_scenario()).await
}

async fn rewind_branch_scenario() -> Result<()> {
    use codex_app_server_protocol::ClientRequest;
    use codex_app_server_protocol::JSONRPCErrorError;
    use codex_app_server_protocol::SortDirection;
    use codex_app_server_protocol::ThreadBranchAction;
    use codex_app_server_protocol::ThreadBranchAlternative;
    use codex_app_server_protocol::ThreadBranchHead;
    use codex_app_server_protocol::ThreadBranchSplit;
    use codex_app_server_protocol::ThreadBranchesReadResponse;
    use codex_app_server_protocol::ThreadTurnsListResponse;

    let alternative = |leaf: &str, turn: &str| ThreadBranchAlternative {
        leaf_id: leaf.into(),
        turn_id: turn.into(),
        item_id: format!("prompt-{turn}"),
    };
    let split = |turn: &str, alternatives: Vec<ThreadBranchAlternative>| ThreadBranchSplit {
        turn_id: turn.into(),
        item_id: format!("prompt-{turn}"),
        alternatives,
    };
    let metadata = |live: &str, viewed: &str, revision: &str| {
        let a = alternative("leaf-a", "a");
        let b = alternative("leaf-b2", "b");
        let n1 = alternative("leaf-b1", "b1");
        let n2 = alternative("leaf-b2", "b2");
        ThreadBranchesReadResponse {
            live: ThreadBranchHead {
                leaf_id: live.into(),
                revision: revision.into(),
            },
            leaf_id: viewed.into(),
            latest_leaf_id: "leaf-a".into(),
            splits: match viewed {
                "leaf-a" => vec![split("a", vec![a, b])],
                "leaf-b1" => vec![split("b", vec![a, b]), split("b1", vec![n1, n2])],
                "leaf-b2" => vec![split("b", vec![a, b]), split("b2", vec![n1, n2])],
                _ => Vec::new(),
            },
        }
    };
    let page = |turns: Vec<codex_app_server_protocol::Turn>, newer: Option<&str>| {
        codex_app_server_protocol::ThreadBranchesPageResponse {
            editable_prompts: Some(
                turns
                    .iter()
                    .map(|turn| (turn.id.clone(), format!("prompt-{}", turn.id)))
                    .collect(),
            ),
            page: ThreadTurnsListResponse {
                items_revision: None,
                data: turns.into_iter().map(Into::into).collect(),
                next_cursor: newer.map(str::to_owned),
                backwards_cursor: None,
            },
        }
    };
    let thread_id = ThreadId::new();
    let (mut app, mut events, _operations) = make_test_app_with_channels().await;
    attach_thread(&mut app, thread_id);
    // A clipped live window starts after the real opener. Its first visible user is a steer.
    let mut clipped = prompt_turn("steer", "Midturn steer");
    clipped.id = "a-tail".into();
    app.transcript_cells = crate::thread_transcript::branch_turns_to_transcript_cells(
        thread_id,
        app.config.cwd.as_path(),
        vec![prompt_turn("a", "Alpha"), clipped],
        crate::thread_transcript::RawReasoningVisibility::Hidden,
        Some(&app.config),
        &|thread| app.chat_widget.collab_agent_metadata(thread),
        crate::history_cell::ImagePathOrigin::Local,
    );
    while events.try_recv().is_ok() {}
    let (mut server, mut requests, service) =
        crate::app::tests::scripted_server::scripted_server(crate::ThreadParamsMode::Embedded)
            .await?;
    let mut tui = crate::tui::test_support::make_test_tui()?;
    tui.set_owned_screen(/*owned*/ true)?;
    app.render_owned_transcript(&mut tui, SIZE)?;
    let thread_json = serde_json::json!({
        "id": thread_id.to_string(),
        "sessionId": thread_id.to_string(),
        "preview": "",
        "ephemeral": false,
        "historyMode": "paginated",
        "modelProvider": "openai",
        "createdAt": 0,
        "updatedAt": 0,
        "status": {"type": "idle"},
        "cwd": "/tmp/project",
        "cliVersion": "0.0.0",
        "source": "cli",
        "turns": []
    });
    let ack = serde_json::json!({ "thread": thread_json });
    let replies = async {
        let mut refused = false;
        let mut checked_out = false;
        let mut edited = false;
        while let Some(command) = requests.recv().await {
            let (live, revision) = if edited {
                ("provisional", "revision-provisional")
            } else if checked_out {
                ("leaf-b1", "revision-b")
            } else {
                ("leaf-a", "revision-a")
            };
            let reply = match *command.request {
                ClientRequest::ThreadBranchesRead { params, .. } => {
                    assert_eq!(params.thread_id, thread_id.to_string());
                    serde_json::to_value(metadata(
                        live,
                        params.leaf_id.as_deref().unwrap_or(live),
                        revision,
                    ))?
                }
                ClientRequest::ThreadBranchesPage { params, .. } => {
                    assert_eq!(params.thread_id, thread_id.to_string());
                    let page = match (
                        params.leaf_id.as_str(),
                        params.anchor_turn_id.as_deref(),
                        params.cursor.as_deref(),
                    ) {
                        ("leaf-b2", Some("b"), None) => {
                            assert_eq!(params.sort_direction, Some(SortDirection::Asc));
                            let mut result =
                                page(vec![prompt_turn("b", "Beta")], Some("beta-next"));
                            result.page.backwards_cursor = Some("beta-previous".into());
                            result
                        }
                        ("leaf-b2", None, Some("beta-previous")) => {
                            assert_eq!(params.sort_direction, Some(SortDirection::Desc));
                            page(vec![prompt_turn("earlier", &"Earlier\n".repeat(20))], None)
                        }
                        ("leaf-b2", None, Some("beta-next")) => {
                            page(vec![prompt_turn("b2", "Beta nested two")], None)
                        }
                        ("leaf-b1", Some("b1"), None) => {
                            let mut first = prompt_turn("b1", "Beta nested one");
                            first
                                .items
                                .extend(prompt_turn("b1-steer", "Kept steer").items);
                            page(
                                vec![
                                    first,
                                    answered_turn(
                                        "b1-tail",
                                        "Beta tail one",
                                        "Retained answer one",
                                    ),
                                ],
                                None,
                            )
                        }
                        ("leaf-a", Some("a"), None) => {
                            if params.limit == Some(1) {
                                assert!(checked_out, "a prompt edit read requires Enter");
                                page(vec![prompt_turn("a", "Alpha")], None)
                            } else {
                                assert_eq!(params.limit, Some(super::PAGE_TURNS));
                                page(
                                    vec![
                                        prompt_turn("a", "Alpha"),
                                        prompt_turn("a-tail", "Alpha tail"),
                                    ],
                                    None,
                                )
                            }
                        }
                        ("leaf-a", Some("a-tail"), None) if edited => {
                            assert_eq!(params.limit, Some(1));
                            page(vec![prompt_turn("a-tail", "Alpha tail")], None)
                        }
                        ("provisional", None, None) => page(Vec::new(), None),
                        ("leaf-a", None, None) => {
                            assert_eq!(params.limit, Some(super::PAGE_TURNS));
                            assert_eq!(params.sort_direction, Some(SortDirection::Desc));
                            let mut tail = prompt_turn("a-tail", "Alpha tail");
                            tail.status = codex_app_server_protocol::TurnStatus::Interrupted;
                            tail.items
                                .extend(prompt_turn("steer", "Midturn steer").items);
                            page(
                                vec![
                                    tail,
                                    prompt_turn("a", "Alpha"),
                                    prompt_turn("earlier", &"Earlier\n".repeat(20)),
                                ],
                                None,
                            )
                        }
                        _ => {
                            color_eyre::eyre::bail!("unexpected branch page: {params:?}");
                        }
                    };
                    serde_json::to_value(page)?
                }
                ClientRequest::ThreadBranchesCheckout { params, .. } => {
                    assert_eq!(params.expected.leaf_id, live);
                    assert_eq!(params.expected.revision, revision);
                    match params.action {
                        ThreadBranchAction::Checkout => {
                            assert!(!checked_out && !edited);
                            assert_eq!(params.leaf_id, "leaf-b1");
                            if !refused {
                                refused = true;
                                command
                                    .response
                                    .send(Ok(Err(JSONRPCErrorError {
                                        code: -32603,
                                        message: "idle cutover timed out before writing history"
                                            .into(),
                                        data: Some(serde_json::json!({"historyChanged": false})),
                                    })))
                                    .map_err(|_| color_eyre::eyre::eyre!("lost refusal reply"))?;
                                continue;
                            }
                            checked_out = true;
                        }
                        ThreadBranchAction::Edit {
                            before_turn_id,
                            before_item_id,
                        } => {
                            if edited {
                                assert_eq!(
                                    (
                                        params.leaf_id.as_str(),
                                        before_turn_id.as_str(),
                                        before_item_id.as_str()
                                    ),
                                    ("leaf-a", "a-tail", "prompt-a-tail"),
                                );
                                command
                                    .response
                                    .send(Ok(Err(JSONRPCErrorError {
                                        code: -32603,
                                        message: "history cutover receipt lost".into(),
                                        data: None,
                                    })))
                                    .map_err(|_| color_eyre::eyre::eyre!("lost ambiguous reply"))?;
                                return Ok::<_, color_eyre::Report>(());
                            }
                            assert_eq!(before_item_id, "prompt-a");
                            assert!(checked_out);
                            assert_eq!(
                                (params.leaf_id.as_str(), before_turn_id.as_str()),
                                ("leaf-a", "a")
                            );
                            edited = true;
                        }
                    }
                    if edited {
                        serde_json::json!({
                            "thread": thread_json,
                            "turnsBackwardsCursor": "retained-turn",
                            "itemsBackwardsCursor": "retained-item"
                        })
                    } else {
                        ack.clone()
                    }
                }
                ClientRequest::ThreadTurnsList { params, .. } => {
                    assert_eq!(params.cursor.as_deref(), Some("retained-turn"));
                    let mut turn = prompt_turn("ancestor", "Inherited");
                    turn.items.clear();
                    turn.items_view = codex_app_server_protocol::TurnItemsView::NotLoaded;
                    serde_json::to_value(page(vec![turn], Some("older-turns")).page)?
                }
                ClientRequest::ThreadItemsList { params, .. } => {
                    assert_eq!(serde_json::to_value(params.cursor)?, "retained-item");
                    let limit = params
                        .limit
                        .ok_or_else(|| color_eyre::eyre::eyre!("unbounded history read"))?;
                    let data = (0..limit)
                        .map(|i| serde_json::json!({
                            "turnId": "ancestor",
                            "item": answered_turn(&i.to_string(), "", "Retained answer").items[1]
                        }))
                        .collect::<Vec<_>>();
                    serde_json::json!({"data": data, "nextCursor": "older-items"})
                }
                request => {
                    color_eyre::eyre::bail!(
                        "unexpected request in the branch browser: {request:?}"
                    );
                }
            };
            command
                .response
                .send(Ok(Ok(reply)))
                .map_err(|_| color_eyre::eyre::eyre!("lost scripted reply"))?;
        }
        color_eyre::eyre::bail!("ambiguous branch edit request was never issued");
    };
    let use_browser = async {
        app.chat_widget.set_raw_output_mode(true);
        app.transcript_view
            .set_presentation(true, app.chat_widget.history_render_mode());
        press(&mut app, &mut tui, &mut server, &mut events, REWIND).await?;
        assert!(
            highlighted(&tui).is_empty(),
            "never offer an unverified live row"
        );
        settle_rewind(&mut app, &mut tui, &mut server, &mut events).await?;
        assert_eq!(highlighted(&tui).last(), block("Alpha tail").last());
        let frame = buffer_text(last_rendered_buffer(&tui.terminal));
        assert!(
            app.rewind_preview()
                .is_some_and(|preview| preview.view.remaining_area().is_empty())
                && frame.contains("User (1/2)")
                && !frame.contains("Midturn steer"),
            "{frame}"
        );
        press(
            &mut app,
            &mut tui,
            &mut server,
            &mut events,
            KeyCode::Up.into(),
        )
        .await?;
        settle_rewind(&mut app, &mut tui, &mut server, &mut events).await?;
        assert!(app.transcript_view.dialogue_only());
        assert_eq!(highlighted(&tui), ["▽  User (1/2)", "(   Alpha"]);
        let frame = buffer_text(last_rendered_buffer(&tui.terminal));
        assert!(
            frame.contains("Earlier")
                && frame.contains("Alpha tail")
                && frame.contains("←→ version")
                && frame.contains("end last chat"),
            "{frame}"
        );
        // Reverse before the first response: a late right-hand read must not steal the view.
        for key in [KeyCode::Right.into(), KeyCode::Left.into()] {
            press(&mut app, &mut tui, &mut server, &mut events, key).await?;
        }
        settle_rewind(&mut app, &mut tui, &mut server, &mut events).await?;
        assert_eq!(highlighted(&tui), ["▽  User (1/2)", "(   Alpha"]);
        press(
            &mut app,
            &mut tui,
            &mut server,
            &mut events,
            KeyCode::Right.into(),
        )
        .await?;
        settle_rewind(&mut app, &mut tui, &mut server, &mut events).await?;
        assert_eq!(highlighted(&tui), ["▽  User (2/2)", "(   Beta"]);
        assert!(buffer_text(last_rendered_buffer(&tui.terminal)).contains("Earlier"));
        // A single step crosses the page boundary and reaches the next prompt.
        press(
            &mut app,
            &mut tui,
            &mut server,
            &mut events,
            KeyCode::Down.into(),
        )
        .await?;
        settle_rewind(&mut app, &mut tui, &mut server, &mut events).await?;
        // A jump into newly loaded rows can start at content below the heading.
        assert_eq!(highlighted(&tui).last(), block("Beta nested two").last());
        press(
            &mut app,
            &mut tui,
            &mut server,
            &mut events,
            KeyCode::Left.into(),
        )
        .await?;
        settle_rewind(&mut app, &mut tui, &mut server, &mut events).await?;
        assert_eq!(highlighted(&tui), ["▽  User (1/2)", "(   Beta nested one"]);
        let preview = buffer_text(last_rendered_buffer(&tui.terminal));
        assert!(
            preview.contains("Response")
                && !preview.contains("Retained answer one")
                && !preview.contains("Kept steer"),
            "{preview}"
        );
        // The preview does not replace live cells or consume the existing draft.
        assert!(
            app.transcript_cells
                .iter()
                .any(|cell| super::as_prompt(cell).is_some_and(|cell| cell.message == "Alpha"))
        );
        app.chat_widget.apply_external_edit("unsent draft".into());
        for refused in [true, false] {
            press(
                &mut app,
                &mut tui,
                &mut server,
                &mut events,
                KeyCode::Esc.into(),
            )
            .await?;
            settle_rewind(&mut app, &mut tui, &mut server, &mut events).await?;
            assert_eq!(app.chat_widget.shows_rewind(), refused);
            assert!(!app.thread_unavailable(thread_id));
            assert_eq!(app.chat_widget.composer_text_with_pending(), "unsent draft");
        }
        assert!(highlighted(&tui).is_empty() && !app.chat_widget.shows_rewind());
        app.render_owned_transcript(&mut tui, Size::new(80, 24))?;
        let kept = buffer_text(last_rendered_buffer(&tui.terminal));
        // The reopened composer occupies more rows than the rewind footer. The viewport
        // keeps the selected prompt rather than following the new live tail.
        assert!(
            kept.contains("Beta nested one")
                && kept.contains("Retained answer one")
                && kept.contains("Kept steer"),
            "{kept}"
        );
        assert_eq!(app.chat_widget.composer_text_with_pending(), "unsent draft");

        press(&mut app, &mut tui, &mut server, &mut events, REWIND).await?;
        press(
            &mut app,
            &mut tui,
            &mut server,
            &mut events,
            KeyCode::End.into(),
        )
        .await?;
        settle_rewind(&mut app, &mut tui, &mut server, &mut events).await?;
        assert_eq!(highlighted(&tui), block("Alpha tail"));
        for key in [KeyCode::Up.into(), KeyCode::Enter.into()] {
            press(&mut app, &mut tui, &mut server, &mut events, key).await?;
        }
        settle_rewind(&mut app, &mut tui, &mut server, &mut events).await?;
        assert!(!app.chat_widget.shows_rewind());
        let draft = app.chat_widget.composer_text_with_pending();
        assert!(
            draft.starts_with("Alpha") && draft.ends_with("unsent draft"),
            "{draft}"
        );
        assert!(!app.transcript_cells.iter().any(super::is_prompt));
        // The replacement tail has a continuation even though its predecessor was exhausted.
        assert!(app.scrollback_has_older_history);
        assert_eq!(app.transcript_view.history, TranscriptHistoryState::Partial);
        let cursor = HistoryCursor::Items("older-items".into());
        assert_eq!(
            server.begin_older_history_page(thread_id),
            Some(cursor.clone())
        );
        server.cancel_older_history_page(thread_id, &cursor);
        // An unsubmitted replacement has no prompt of its own and is not the last actual chat.
        press(&mut app, &mut tui, &mut server, &mut events, REWIND).await?;
        settle_rewind(&mut app, &mut tui, &mut server, &mut events).await?;
        assert!(app.chat_widget.rewind_has_focus());
        assert_eq!(highlighted(&tui), Vec::<String>::new());
        press(
            &mut app,
            &mut tui,
            &mut server,
            &mut events,
            KeyCode::End.into(),
        )
        .await?;
        settle_rewind(&mut app, &mut tui, &mut server, &mut events).await?;
        assert_eq!(highlighted(&tui), block("Alpha tail"));

        press(
            &mut app,
            &mut tui,
            &mut server,
            &mut events,
            KeyCode::Enter.into(),
        )
        .await?;
        settle_rewind(&mut app, &mut tui, &mut server, &mut events).await?;
        assert!(app.thread_unavailable(thread_id) && app.chat_widget.rewind_has_focus());
        assert_eq!(app.chat_widget.composer_text_with_pending(), draft);
        press(
            &mut app,
            &mut tui,
            &mut server,
            &mut events,
            KeyCode::Esc.into(),
        )
        .await?;
        assert!(app.thread_unavailable(thread_id) && !app.chat_widget.rewind_has_focus());
        Ok::<_, color_eyre::Report>(())
    };
    Box::pin(tokio::time::timeout(
        std::time::Duration::from_secs(10),
        async { tokio::try_join!(use_browser, replies) },
    ))
    .await??;
    server.shutdown().await?;
    service.await??;
    tui.set_owned_screen(/*owned*/ false)?;
    Ok(())
}

fn prompt_turn(id: &str, text: &str) -> codex_app_server_protocol::Turn {
    use codex_app_server_protocol::ThreadItemPayload;
    use codex_app_server_protocol::TurnStatus;
    use codex_app_server_protocol::UserInput;

    crate::app::tests::test_turn(
        id,
        TurnStatus::Completed,
        vec![ThreadItemPayload::UserMessage {
            id: format!("prompt-{id}"),
            client_id: None,
            source_response_item_id: None,
            content: vec![UserInput::Text {
                text: text.into(),
                text_elements: Vec::new(),
            }],
        }],
    )
}

fn answered_turn(id: &str, prompt: &str, reply: &str) -> codex_app_server_protocol::Turn {
    let mut turn = prompt_turn(id, prompt);
    turn.items
        .push(codex_app_server_protocol::ThreadItem::untimed(
            codex_app_server_protocol::ThreadItemPayload::AgentMessage {
                file_environment: None,
                id: format!("answer-{id}"),
                text: reply.into(),
                phase: Some(codex_protocol::models::MessagePhase::FinalAnswer),
                moderation: None,
                memory_citation: None,
                delivery: None,
                questions: None,
            },
        ));
    turn
}

async fn settle_rewind(
    app: &mut App,
    tui: &mut Tui,
    server: &mut AppServerSession,
    events: &mut UnboundedReceiver<AppEvent>,
) -> Result<()> {
    while !events.is_empty()
        || app.rewind.as_ref().is_some_and(|rewind| {
            rewind.read.is_some() || matches!(rewind.phase, super::Phase::CheckingOut(_))
        })
    {
        tokio::select! {
            Some(event) = events.recv() => { Box::pin(app.handle_event(tui, server, event)).await?; }
            Some(completion) = app.server_operations.control_rx.recv() => {
                Box::pin(app.handle_server_completion(tui, server, completion)).await?;
            }
            Some(completion) = app.thread_delivery.completion_rx.recv() => {
                app.handle_local_thread_completion(server, completion).await?;
            }
        }
    }
    app.render_owned_transcript(tui, SIZE)?;
    Ok(())
}
