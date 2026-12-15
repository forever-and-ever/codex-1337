//! Exercises origin-bound approval replies through real WebSocket workers.

use super::*;
use crate::app::app_server_requests::BufferedServerRequest;
use crate::app_event::AppEvent;
use crate::app_server_session::AppServerSession;
use crate::app_server_session::ThreadParamsMode;
use crate::chatwidget::tests::helpers::set_active_cell;
use crate::history_cell;
use codex_app_server_client::AppServerEvent;
use codex_app_server_protocol::CommandExecutionApprovalDecision;
use codex_app_server_protocol::CommandExecutionRequestApprovalParams;
use codex_app_server_protocol::FileChangeApprovalDecision;
use codex_app_server_protocol::FileChangeRequestApprovalParams;
use codex_app_server_protocol::JSONRPCMessage;
use codex_app_server_protocol::JSONRPCResponse;
use codex_app_server_protocol::ToolRequestUserInputParams;
use codex_app_server_protocol::ToolRequestUserInputResponse;
use codex_protocol::ThreadId;
use futures::SinkExt;
use futures::StreamExt;
use pretty_assertions::assert_eq;
use serde_json::json;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Duration;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;

async fn connection() -> color_eyre::Result<(
    AppServerSession,
    mpsc::UnboundedReceiver<JSONRPCMessage>,
    JoinHandle<color_eyre::Result<()>>,
)> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = crate::resolve_remote_addr(&format!("ws://{}", listener.local_addr()?))?;
    let (observed, receiver) = mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await?;
        let mut socket = tokio_tungstenite::accept_async(stream).await?;
        while let Some(frame) = socket.next().await {
            let Message::Text(text) = frame? else {
                continue;
            };
            let message: JSONRPCMessage = serde_json::from_str(&text)?;
            match message {
                JSONRPCMessage::Request(request) if request.method == "initialize" => {
                    socket
                        .send(Message::Text(
                            json!({"id":request.id,"result":{
                                "userAgent":"retained-reply-test","codexHome":std::env::temp_dir(),
                                "platformFamily":std::env::consts::FAMILY,
                                "platformOs":std::env::consts::OS
                            }})
                            .to_string()
                            .into(),
                        ))
                        .await?;
                }
                JSONRPCMessage::Notification(_) => {}
                message => observed.send(message)?,
            }
        }
        Ok(())
    });
    let client = crate::connect_remote_app_server(endpoint).await?;
    Ok((
        AppServerSession::new(
            crate::backend_id::BackendId::new(),
            client,
            ThreadParamsMode::Remote,
        ),
        receiver,
        task,
    ))
}

fn patch_request(thread_id: ThreadId) -> ServerRequest {
    ServerRequest::FileChangeRequestApproval {
        request_id: AppServerRequestId::Integer(7),
        params: FileChangeRequestApprovalParams {
            thread_id: thread_id.to_string(),
            turn_id: "turn".into(),
            item_id: "patch".into(),
            started_at_ms: 0,
            reason: None,
            grant_root: None,
        },
    }
}

fn command_request(thread_id: ThreadId) -> ServerRequest {
    ServerRequest::CommandExecutionRequestApproval {
        request_id: AppServerRequestId::Integer(7),
        params: CommandExecutionRequestApprovalParams {
            kind: Default::default(),
            thread_id: thread_id.to_string(),
            turn_id: "turn".into(),
            item_id: "command".into(),
            started_at_ms: 0,
            approval_id: None,
            environment_id: None,
            reason: None,
            network_approval_context: None,
            command: Some("echo hello".into()),
            cwd: None,
            command_actions: None,
            additional_permissions: None,
            proposed_execpolicy_amendment: None,
            proposed_network_policy_amendments: None,
            available_decisions: None,
        },
    }
}

#[tokio::test]
async fn direct_and_buffered_colliding_ids_reply_on_their_origin() -> color_eyre::Result<()> {
    let (mut app, mut events, _ops) = crate::app::tests::make_test_app_with_channels().await;
    let (command_server, mut command_replies, command_task) = connection().await?;
    let (mut patch_server, mut patch_replies, patch_task) = connection().await?;
    let command_thread = ThreadId::new();
    let patch_thread = ThreadId::new();
    app.primary_thread_id = Some(command_thread);
    app.active_thread_id = Some(command_thread);
    app.ensure_thread_channel(command_thread);
    app.ensure_thread_channel(patch_thread);
    app.agents_overview
        .dispatched_requests
        .entry(patch_thread)
        .or_default();

    // The click has left the widget but the old prompt is withdrawn before
    // the mailbox drains. Its label is reused and even the RPC IDs print alike.
    app.chat_widget
        .handle_thread_session(crate::app::tests::test_thread_session(
            command_thread,
            app.config.cwd.to_path_buf(),
        ));
    let mut expired = command_request(command_thread);
    let ServerRequest::CommandExecutionRequestApproval { request_id, .. } = &mut expired else {
        unreachable!()
    };
    *request_id = AppServerRequestId::String("7".into());
    app.pending_app_server_requests
        .note_buffered_request(&BufferedServerRequest::new(
            expired.clone(),
            &command_server.request_handle(),
        ));
    app.chat_widget.handle_server_request(expired.clone(), None);
    app.chat_widget
        .handle_key_event(crossterm::event::KeyCode::Char('y').into());
    let delayed = std::iter::from_fn(|| events.try_recv().ok())
        .find_map(|event| match event {
            AppEvent::SubmitThreadOp {
                thread_id,
                op: op @ AppCommand::ExecApproval { .. },
            } if thread_id == command_thread => Some(op),
            _ => None,
        })
        .expect("approval from previous prompt");
    app.pending_app_server_requests
        .resolve_notification(&command_thread.to_string(), expired.id())
        .unwrap();

    app.handle_app_server_event(
        &command_server,
        AppServerEvent::ServerRequest(Box::new(command_request(command_thread))),
    )
    .await;
    app.handle_app_server_event(
        &patch_server,
        AppServerEvent::ServerRequest(Box::new(patch_request(patch_thread))),
    )
    .await;

    // Neither a duplicate from a different worker nor a wrong-kind response
    // can replace or consume the outstanding command.
    app.pending_app_server_requests
        .note_buffered_request(&BufferedServerRequest::new(
            command_request(command_thread),
            &patch_server.request_handle(),
        ));
    app.submit_thread_op(
        &mut patch_server,
        command_thread,
        AppCommand::PatchApproval {
            id: AppServerRequestId::Integer(7),
            decision: FileChangeApprovalDecision::Accept,
        },
    )
    .await?;
    app.submit_thread_op(&mut patch_server, command_thread, delayed)
        .await?;
    assert!(
        app.pending_app_server_requests
            .contains_server_request(&command_request(command_thread))
    );
    app.submit_thread_op(
        &mut patch_server,
        command_thread,
        AppCommand::ExecApproval {
            id: AppServerRequestId::Integer(7),
            decision: CommandExecutionApprovalDecision::Decline,
        },
    )
    .await?;
    app.primary_thread_id = Some(patch_thread);
    app.active_thread_id = Some(patch_thread);
    app.replay_agents_overview_requests(&command_server, patch_thread)
        .await;
    app.submit_thread_op(
        &mut patch_server,
        patch_thread,
        AppCommand::PatchApproval {
            id: AppServerRequestId::Integer(7),
            decision: FileChangeApprovalDecision::Accept,
        },
    )
    .await?;

    assert_eq!(
        timeout(Duration::from_secs(/*secs*/ 5), command_replies.recv()).await?,
        Some(JSONRPCMessage::Response(JSONRPCResponse {
            id: AppServerRequestId::Integer(7),
            result: json!({"decision":"decline"})
        }))
    );
    assert_eq!(
        timeout(Duration::from_secs(/*secs*/ 5), patch_replies.recv()).await?,
        Some(JSONRPCMessage::Response(JSONRPCResponse {
            id: AppServerRequestId::Integer(7),
            result: json!({"decision":"accept"})
        }))
    );
    command_server.shutdown().await?;
    patch_server.shutdown().await?;
    command_task.await??;
    patch_task.await??;
    Ok(())
}

#[tokio::test]
async fn closed_origin_consumes_reply_without_falling_through() -> color_eyre::Result<()> {
    let (mut app, _events, _ops) = crate::app::tests::make_test_app_with_channels().await;
    let (original, _replies, task) = connection().await?;
    let thread = ThreadId::new();
    let request = BufferedServerRequest::new(patch_request(thread), &original.request_handle());
    app.pending_app_server_requests
        .note_buffered_request(&request);
    app.enqueue_thread_request(thread, request.request).await?;
    original.shutdown().await?;
    task.await??;

    let (mut current, mut rerouted, current_task) = connection().await?;
    assert!(
        app.try_resolve_app_server_request(
            &current,
            thread,
            &AppCommand::PatchApproval {
                id: AppServerRequestId::Integer(7),
                decision: FileChangeApprovalDecision::Accept,
            },
        )
        .await?
    );
    assert!(
        app.thread_event_channels[&thread]
            .store
            .lock()
            .await
            .pending_replay_requests()
            .is_empty()
    );
    // A closed origin settles as uncertain, not as an empty operation lane.
    let completion = timeout(
        Duration::from_secs(5),
        app.server_operations.control_rx.recv(),
    )
    .await?
    .expect("reply delivery completion");
    let mut tui = crate::tui::test_support::make_test_tui()?;
    app.handle_server_completion(&mut tui, &mut current, completion)
        .await?;
    assert!(rerouted.try_recv().is_err());
    current.shutdown().await?;
    current_task.await??;
    Ok(())
}

#[tokio::test]
async fn only_the_live_question_gets_a_reply_and_history() -> color_eyre::Result<()> {
    let mut app = crate::app::test_support::make_test_app().await;
    let (sender, mut events) = mpsc::unbounded_channel();
    app.app_event_tx = crate::app_event_sender::AppEventSender::for_app(sender);
    let mut tui = crate::tui::test_support::make_test_tui()?;
    let init = app.chatwidget_init_for_forked_or_resumed_thread(
        &mut tui,
        app.config.clone(),
        /*initial_user_message*/ None,
    );
    app.chat_widget = crate::chatwidget::ChatWidget::new_with_app_event(init);
    let (mut server, mut replies, task) = connection().await?;
    let thread = ThreadId::new();
    app.active_thread_id = Some(thread);
    app.ensure_thread_channel(thread);
    // An MCP call can ask for approval after its activity has started.
    let call = history_cell::new_active_mcp_tool_call(
        "same-item".into(),
        history_cell::McpInvocation {
            server: "search".into(),
            environment_id: None,
            tool: "find".into(),
            arguments: None,
        },
        /*animations_enabled*/ false,
    );
    set_active_cell(&mut app.chat_widget, Box::new(call));
    let pending = &mut app.pending_app_server_requests;
    for id in [8, 9] {
        let request = ServerRequest::ToolRequestUserInput {
            request_id: AppServerRequestId::Integer(id),
            params: ToolRequestUserInputParams {
                thread_id: thread.to_string(),
                turn_id: "turn".into(),
                item_id: "same-item".into(),
                questions: Vec::new(),
                is_blocking: true,
                auto_resolution_ms: None,
            },
        };
        pending.note_buffered_request(&BufferedServerRequest::new(
            request,
            &server.request_handle(),
        ));
    }
    pending
        .resolve_notification(&thread.to_string(), &AppServerRequestId::Integer(8))
        .unwrap();
    let answer = |id| AppCommand::UserInputAnswer {
        id: AppServerRequestId::Integer(id),
        response: ToolRequestUserInputResponse {
            answers: HashMap::new(),
        },
    };
    // Ignore initial widget updates before verifying the stale reply sends nothing.
    while events.try_recv().is_ok() {}
    assert!(
        app.try_resolve_app_server_request(&server, thread, &answer(/*id*/ 8))
            .await?
    );
    assert!(events.try_recv().is_err());
    assert!(
        app.try_resolve_app_server_request(&server, thread, &answer(/*id*/ 9))
            .await?
    );
    app.settle_turn_submissions(&mut server).await?;
    let AppEvent::ThreadViewEvent { view_id, event } = events.try_recv()? else {
        panic!("expected a result addressed to the answering editor");
    };
    assert_eq!(&view_id, app.chat_widget.view_id());
    assert!(matches!(*event, AppEvent::InsertHistoryCell(_)));
    assert!(
        app.chat_widget
            .active_cell_transcript_lines(/*width*/ 80)
            .is_some()
    );
    assert_eq!(
        timeout(Duration::from_secs(/*secs*/ 5), replies.recv()).await?,
        Some(JSONRPCMessage::Response(JSONRPCResponse {
            id: AppServerRequestId::Integer(9),
            result: json!({"answers": {}})
        }))
    );
    server.shutdown().await?;
    task.await??;
    Ok(())
}
