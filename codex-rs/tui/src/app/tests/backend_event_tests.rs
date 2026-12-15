//! Incoming events cannot use a colliding native thread ID to mutate another backend's state.

use super::*;
use crate::app_server_session::AppServerSessionEvent;
use crate::backend_id::BackendId;
use codex_app_server_client::AppServerEvent;
use codex_app_server_protocol::AccountRateLimitsUpdatedNotification;
use codex_app_server_protocol::AccountUpdatedNotification;
use pretty_assertions::assert_eq;

#[tokio::test]
async fn foreign_backend_events_leave_thread_cache_and_connection_untouched() -> Result<()> {
    let (mut app, mut events, _) = make_test_app_with_channels().await;
    let (server, requests, proxy) =
        session_lifecycle_requests::start_recording_remote_app_server(&app.config).await?;
    app.app_server_target = AppServerTarget::Remote {
        endpoint: crate::resolve_remote_addr("ws://127.0.0.1:1")?,
    };
    let id = ThreadId::new();
    app.primary_thread_id = Some(id);
    set_test_initial_prompt(&mut app, String::new());
    app.chat_widget
        .handle_thread_session(test_thread_session(id, app.config.cwd.to_path_buf()));
    app.chat_widget
        .restore_user_message_to_composer("keep draft".into());
    app.ensure_thread_channel(id);
    app.activate_thread_channel(id).await;
    while events.try_recv().is_ok() {}
    requests.lock().unwrap().clear();
    let input = app.chat_widget.capture_thread_input_state();
    let hard_stop_generation = app.rate_limit_hard_stop_generation;
    let foreign = BackendId::new();
    let request = exec_approval_request(id, "foreign-turn", "command", /*approval_id*/ None);
    for event in [
        AppServerEvent::ServerNotification(Box::new(turn_started_notification(id, "foreign-turn"))),
        AppServerEvent::ServerRequest(Box::new(request.clone())),
        AppServerEvent::Lagged { skipped: 1 },
        AppServerEvent::Disconnected {
            message: "foreign disconnected".into(),
        },
    ] {
        app.handle_backend_event(
            &server,
            AppServerSessionEvent {
                backend_id: foreign,
                event,
            },
        )
        .await;
    }
    for event in [
        AppServerEvent::Lagged { skipped: 1 },
        AppServerEvent::Disconnected {
            message: "background disconnected".into(),
        },
        AppServerEvent::ServerNotification(Box::new(ServerNotification::AccountUpdated(
            AccountUpdatedNotification {
                reason: None,
                auth_mode: None,
                plan_type: None,
            },
        ))),
        AppServerEvent::ServerNotification(Box::new(ServerNotification::AccountRateLimitsUpdated(
            AccountRateLimitsUpdatedNotification {
                thread_id: None,
                rate_limits: serde_json::from_value(
                    serde_json::json!({ "spendControlReached": true }),
                )?,
            },
        ))),
    ] {
        app.handle_polled_backend_event(
            &server,
            foreign,
            AppServerSessionEvent {
                backend_id: server.backend_id(),
                event,
            },
        )
        .await;
    }
    assert!(!app.reconnect.offline);
    assert_eq!(app.rate_limit_hard_stop_generation, hard_stop_generation);
    assert!(
        !app.pending_app_server_requests
            .contains_server_request(&request)
    );
    assert_eq!(app.chat_widget.capture_thread_input_state(), input);
    assert!(requests.lock().unwrap().is_empty());
    assert!(events.try_recv().is_err());
    {
        let store = app.thread_event_channels[&id].store.lock().await;
        assert_eq!(store.active_turn_id(), None);
        assert!(store.pending_replay_requests().is_empty());
    }
    app.handle_backend_event(
        &server,
        AppServerSessionEvent {
            backend_id: server.backend_id(),
            event: AppServerEvent::ServerNotification(Box::new(turn_started_notification(
                id,
                "owned-turn",
            ))),
        },
    )
    .await;
    assert_eq!(
        app.thread_event_channels[&id]
            .store
            .lock()
            .await
            .active_turn_id(),
        Some("owned-turn")
    );
    let mut tui = crate::tui::test_support::make_test_tui()?;
    app.drain_active_thread_events(&mut tui).await?;
    app.handle_backend_event(
        &server,
        AppServerSessionEvent {
            backend_id: server.backend_id(),
            event: AppServerEvent::Disconnected {
                message: "owned connection ended".into(),
            },
        },
    )
    .await;
    app.drain_active_thread_events(&mut tui).await?;
    assert!(
        app.reconnect.offline,
        "the owning native connection loss starts recovery"
    );
    assert_eq!(app.chat_widget.composer_text_with_pending(), "keep draft");
    assert!(
        requests.lock().unwrap().is_empty(),
        "receiver loss cannot initiate server work"
    );
    server.shutdown().await?;
    proxy.await??;
    Ok(())
}

#[tokio::test]
async fn transport_events_retain_the_session_backend() -> Result<()> {
    let app = make_test_app().await;
    let (mut server, _, proxy) =
        session_lifecycle_requests::start_recording_remote_app_server(&app.config).await?;
    let started = server.start_thread(&app.config).await?;
    server
        .thread_settings_update(codex_app_server_protocol::ThreadSettingsUpdateParams {
            thread_id: started.session.thread_id.to_string(),
            permissions: Some(":read-only".into()),
            ..Default::default()
        })
        .await?;
    let event = tokio::time::timeout(
        std::time::Duration::from_secs(/*secs*/ 5),
        server.next_event(),
    )
    .await?
    .expect("settings update emits an event");
    let owner = server.backend_id();
    assert_eq!(event.backend_id, owner);
    let mut backend = super::super::backend_sessions::BackendSession::new(server);
    backend.defer_startup(event);
    assert!(backend.take_ready_startup(|_| false).is_none());
    let event = backend
        .take_ready_startup(|_| true)
        .expect("registered child retains its source event");
    assert_eq!(event.backend_id, owner);
    backend.defer_startup(event);
    backend.resume_events(owner);
    assert!(
        backend.take_ready_startup(|_| true).is_none(),
        "a new connection cannot receive retired startup events"
    );
    backend.shutdown().await?;
    proxy.await??;
    Ok(())
}

#[tokio::test]
async fn handoff_keeps_draft_and_approval_on_their_backend_during_other_backend_loss() -> Result<()>
{
    use crate::app::backend_handoff::OpenThread;
    use crate::app::backend_handoff::Prepared;
    use crate::app::backend_sessions::BackendSession;

    let (mut app, mut events, mut ops) = make_test_app_with_channels().await;
    let mut tui = crate::tui::test_support::make_test_tui()?;
    let local = crate::start_embedded_app_server_for_picker(&app.config).await?;
    let mut home = crate::start_embedded_app_server_for_picker(&app.config).await?;
    let home_bootstrap = home.bootstrap(&app.config).await?;
    let local_id = local.backend_id();
    let home_id = home.backend_id();
    let mut backend = BackendSession::new(local);
    let id = ThreadId::new();
    let cwd = app.config.cwd.to_path_buf();
    let local_target = app.app_server_target.clone();
    let home_target = AppServerTarget::Remote {
        endpoint: crate::resolve_remote_addr("ssh://fake-home")?,
    };
    let home_config = app.config.clone();
    app.harness_overrides.model_provider = Some("laptop-provider".into());
    app.enqueue_primary_thread_session(test_thread_session(id, cwd.clone()), Vec::new())
        .await?;
    app.observe_displayed_visit(local_id);
    // Enter was pressed but its submission is still queued behind the host switch.
    app.chat_widget
        .restore_user_message_to_composer("laptop only".into());
    app.chat_widget.handle_key_event(KeyCode::Enter.into());
    app.app_event_tx.send(AppEvent::SubmitThreadOp {
        thread_id: id,
        op: next_user_turn_op(&mut ops),
    });
    app.chat_widget
        .restore_user_message_to_composer("laptop draft".into());
    app.commit_backend_handoff(
        &mut tui,
        &mut backend,
        &mut events,
        OpenThread {
            backend: home_id,
            thread_id: id,
            from: crate::app::backend_handoff::OpenFrom::Agents,
        },
        home_target,
        Some(Box::new(Prepared::new(home, home_config, home_bootstrap))),
    )
    .await?;
    assert_eq!(backend.owner(), home_id);
    assert_eq!(app.harness_overrides.model_provider, None);
    assert!(!app.thread_event_channels.contains_key(&id));
    assert!(!app.agents_overview.input_states.contains_key(&id));
    assert!(app.parked_backends_block_reload());

    // The IDs below really collide, but the parked request carries its laptop reply handle.
    let request = exec_approval_request(id, "laptop-turn", "command", /*approval_id*/ None);
    app.retain_parked_event(
        local_id,
        Some(AppServerSessionEvent {
            backend_id: local_id,
            event: AppServerEvent::ServerRequest(Box::new(request.clone())),
        }),
    )
    .await;
    // A resolution on another thread of the parked host is not its answer.
    app.retain_parked_event(
        local_id,
        Some(AppServerSessionEvent {
            backend_id: local_id,
            event: AppServerEvent::ServerNotification(Box::new(
                ServerNotification::ServerRequestResolved(
                    codex_app_server_protocol::ServerRequestResolvedNotification {
                        thread_id: ThreadId::new().to_string(),
                        request_id: request.id().clone(),
                    },
                ),
            )),
        }),
    )
    .await;
    assert!(
        !app.pending_app_server_requests
            .contains_server_request(&request)
    );
    app.enqueue_primary_thread_session(test_thread_session(id, cwd.clone()), Vec::new())
        .await?;
    app.observe_displayed_visit(home_id);
    assert!(!app.chat_widget.has_queued_follow_up_messages());
    assert!(app.chat_widget.composer_text_with_pending().is_empty());
    // The same thread UUID on two servers is two visits. The local fixture has no
    // saved rollout: its failed preflight must leave the home transcript mounted.
    assert_eq!(app.visit_history.len(), 2);
    Box::pin(app.request_visit(&mut tui, backend.session_mut(), 0)).await?;
    let jump = app
        .backend_handoffs
        .requested
        .take()
        .expect("cross-host visit");
    assert_eq!(jump.backend, local_id);
    assert!(app.backend_open_is_current(jump));
    assert!(
        app.prepare_backend_open(jump, local_target.clone())
            .await
            .is_err()
    );
    assert_eq!(app.visit_history.cursor(), Some(1));
    assert_eq!(backend.owner(), home_id);
    app.chat_widget
        .restore_user_message_to_composer("home draft".into());
    app.begin_reconnect();
    app.handle_tui_event(
        &mut tui,
        backend.session_mut(),
        TuiEvent::Key(KeyEvent::new(KeyCode::Left, KeyModifiers::ALT)),
    )
    .await?;
    assert!(app.backend_open_is_visible());

    app.commit_backend_handoff(
        &mut tui,
        &mut backend,
        &mut events,
        OpenThread {
            backend: local_id,
            thread_id: id,
            from: crate::app::backend_handoff::OpenFrom::Agents,
        },
        local_target,
        None,
    )
    .await?;
    assert_eq!(backend.owner(), local_id);
    assert_eq!(
        app.harness_overrides.model_provider.as_deref(),
        Some("laptop-provider")
    );
    let input = app.agents_overview.input_states.get(&id).cloned();
    let local_epoch = app.reconnect.connection_epoch;
    let local_sender = app.app_event_tx.clone();
    app.retain_parked_event(
        home_id,
        Some(AppServerSessionEvent {
            backend_id: home_id,
            event: AppServerEvent::ServerNotification(Box::new(
                ServerNotification::ThreadArchived(ThreadArchivedNotification {
                    thread_id: id.to_string(),
                }),
            )),
        }),
    )
    .await;
    assert_eq!(app.visit_history.len(), 1);
    assert_eq!(
        app.visit_history.thread_at(0).map(|key| key.backend),
        Some(local_id)
    );
    app.retain_parked_event(home_id, None).await;
    assert!(!app.is_offline());
    assert_eq!(app.reconnect.connection_epoch, local_epoch);
    assert!(
        app.app_event_tx
            .channel()
            .same_channel(&local_sender.channel())
    );
    assert!(!app.backend_handoffs.can_reuse(home_id));

    app.enqueue_primary_thread_session(test_thread_session(id, cwd), Vec::new())
        .await?;
    app.chat_widget.restore_thread_input_state(
        input,
        crate::chatwidget::ThreadInputStateRestoreMode {
            preserve_in_flight_turn: false,
        },
    );
    assert!(!app.chat_widget.maybe_send_next_queued_input());
    assert_eq!(
        render_bottom_popup(&app.chat_widget, 100)
            .matches("laptop only")
            .count(),
        1
    );
    app.replay_agents_overview_requests(backend.session(), id)
        .await;
    assert_eq!(app.chat_widget.composer_text_with_pending(), "laptop draft");
    assert!(
        app.pending_app_server_requests
            .contains_server_request(&request)
    );
    backend.shutdown().await?;
    Ok(())
}
