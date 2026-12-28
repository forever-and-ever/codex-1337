//! Best-effort loaded-thread snapshots during managed app-server shutdown.

use super::connection_handling_websocket::DEFAULT_READ_TIMEOUT;
use super::connection_handling_websocket::create_config_toml;
use anyhow::Context;
use anyhow::Result;
use app_test_support::DEFAULT_APP_SERVER_TEST_ARGS;
use app_test_support::create_final_assistant_message_sse_response;
use codex_app_server_protocol::InitializeCapabilities;
use codex_app_server_protocol::JSONRPCMessage;
use codex_app_server_protocol::RequestId;
use codex_app_server_protocol::ThreadStartResponse;
use codex_app_server_transport::daemon_recovery;
use codex_app_server_transport::daemon_recovery_file_path;
use codex_protocol::protocol::EventMsg;
use codex_rollout::RolloutRecorder;
use codex_uds::UnixStream;
use core_test_support::streaming_sse::StreamingSseChunk;
use core_test_support::streaming_sse::start_streaming_sse_server;
use futures::SinkExt;
use futures::StreamExt;
use pretty_assertions::assert_eq;
use serde_json::json;
use std::path::Path;
#[cfg(unix)]
use std::process::Command as StdCommand;
use std::process::Stdio;
use tempfile::TempDir;
use tokio::process::Child;
use tokio::process::Command;
use tokio::sync::oneshot;
use tokio::time::Duration;
use tokio::time::sleep;
use tokio::time::timeout;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::client_async;
use tokio_tungstenite::tungstenite::Message;

#[cfg(unix)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum Finish {
    Pause,
    Done,
    Commentary,
    Superseded,
}

// One chat can see the notice after a tool. The other's answer is already
// in flight: even an exact match cannot acknowledge a request it never saw.
#[cfg(unix)]
#[test_case::test_case(Finish::Pause; "acknowledged")]
#[test_case::test_case(Finish::Done; "completed_normally")]
#[test_case::test_case(Finish::Commentary; "progress_is_not_an_answer")]
#[test_case::test_case(Finish::Superseded; "new_work_wins")]
#[tokio::test]
async fn managed_rollover_call(finish: Finish) -> Result<()> {
    use core_test_support::responses;

    let home = TempDir::new()?;
    let (release, gate) = oneshot::channel();
    let (finish_other, other_gate) = oneshot::channel();
    let pause = "Checkpoint saved.\nPaused for server rollover.";
    let answer = if finish == Finish::Done {
        "Finished."
    } else {
        pause
    };
    let mut reply = responses::ev_assistant_message("reply", answer);
    if finish == Finish::Commentary {
        reply["item"]["phase"] = json!("commentary");
    }
    let (mock, _completions) = start_streaming_sse_server(vec![
        vec![StreamingSseChunk {
            gate: Some(gate),
            body: responses::sse(vec![
                responses::ev_response_created("work"),
                responses::ev_function_call("step", "list_mcp_resources", "{}"),
                responses::ev_completed("work"),
            ]),
        }],
        vec![stream_chunk(Some(other_gate), pause)?],
        vec![StreamingSseChunk {
            gate: None,
            body: responses::sse(vec![
                responses::ev_response_created("answer"),
                reply,
                responses::ev_completed("answer"),
            ]),
        }],
        vec![stream_chunk(None, "Continued.")?],
    ])
    .await;
    create_config_toml(home.path(), mock.uri(), "never")?;
    let socket = home.path().join("control/server.sock");
    let mut server = spawn_server(home.path(), &socket)?;
    let mut client = connect_default_daemon_client(&socket).await?;
    let chat = start_thread(&mut client, 2, json!({})).await?.thread;
    start_turn(&mut client, 3, &chat.id).await?;
    wait_for_requests(&mock, 1).await?;
    let (source, invited) = if finish == Finish::Done {
        ("tui_side_chat", 1)
    } else {
        ("agent_created_thread", 2)
    };
    let other = start_thread(&mut client, 4, json!({"threadSource":source}))
        .await?
        .thread;
    start_turn(&mut client, 5, &other.id).await?;
    wait_for_requests(&mock, 2).await?;
    let call = "server/rolloverCall";
    assert_eq!(
        request(&mut client, 6, call, json!({})).await?,
        json!({"status":"notPending"})
    );
    super::connection_handling_websocket_unix::send_sighup(&server)?;
    let notification = timeout(DEFAULT_READ_TIMEOUT, async {
        loop {
            let result = request(&mut client, 7, call, json!({})).await?;
            if result["status"] != "notPending" {
                break Ok::<_, anyhow::Error>(result);
            }
            tokio::task::yield_now().await;
        }
    })
    .await??;
    assert_eq!(notification, json!({"status":"pending","invited":invited}));
    assert_eq!(
        request(&mut client, 8, call, json!({})).await?,
        json!({"status":"pending","invited":0})
    );
    release.send(()).expect("first step waiting");
    if finish == Finish::Superseded {
        wait_for_completion(&mut client).await?;
        start_turn(&mut client, 9, &chat.id).await?;
        wait_for_requests(&mock, 4).await?;
    }
    finish_other.send(()).expect("other chat waiting");
    wait_success(&mut server).await?;
    let requests = mock.requests().await;
    assert_eq!(
        requests.len(),
        if finish == Finish::Superseded { 4 } else { 3 }
    );
    let step = std::str::from_utf8(&requests[2])?;
    assert_eq!(
        step.matches("The user requested a server rollover.")
            .count(),
        1
    );
    let saved = daemon_recovery::read_snapshot(&daemon_recovery_file_path(home.path()))?;
    assert!(!saved.turns.contains_key(&other.id));
    assert_eq!(
        saved.turns.get(&chat.id).map(|s| s.reason),
        (finish == Finish::Pause).then_some(daemon_recovery::RecoveryReason::RolloverPause)
    );
    if finish != Finish::Pause {
        return Ok(());
    }
    let mut successor = spawn_server(home.path(), &socket)?;
    wait_for_requests(&mock, 4).await?;
    request_shutdown(&successor, &socket).await?;
    wait_success(&mut successor).await?;
    let requests = mock.requests().await;
    assert_eq!(requests.len(), 4);
    let continuation = std::str::from_utf8(&requests[3])?;
    assert!(continuation.contains("Checkpoint saved."));
    assert_eq!(continuation.matches("Please restart now.").count(), 1);
    assert!(!continuation.contains("interrupted the previous turn"));
    let (history, _, _) =
        RolloutRecorder::load_rollout_items(&chat.path.context("rollout path")?).await?;
    let mut notices = Vec::new();
    for item in &history {
        match item.event_msg() {
            Some(EventMsg::TurnAborted(_)) => panic!("pause recorded as interruption"),
            Some(EventMsg::ItemCompleted(event))
                if let codex_protocol::items::TurnItem::Arrival(row) = &event.item
                    && row.kind == codex_protocol::step_admission::ArrivalKind::Injection
                    && let codex_protocol::step_admission::ArrivalSource::Captured { blocks } =
                        &row.source =>
            {
                notices.extend(blocks);
            }
            _ => {}
        }
    }
    for needle in [
        "The user requested a server rollover.",
        "Please restart now.",
    ] {
        assert_eq!(
            notices.iter().filter(|s| s.contains(needle)).count(),
            1,
            "{needle}"
        );
    }
    Ok(())
}

async fn wait_for_completion(client: &mut WebSocketStream<UnixStream>) -> Result<()> {
    timeout(DEFAULT_READ_TIMEOUT, async {
        loop {
            let Message::Text(text) = client.next().await.context("socket closed")?? else {
                continue;
            };
            if let JSONRPCMessage::Notification(notification) = serde_json::from_str(&text)?
                && notification.method == "turn/completed"
            {
                break;
            }
        }
        Ok::<(), anyhow::Error>(())
    })
    .await?
}

#[tokio::test]
async fn managed_restart_resumes_loaded_threads_without_replaying_work() -> Result<()> {
    let home = TempDir::new()?;
    let (release_response, response_gate) = oneshot::channel();
    let (release_recovered, recovered_gate) = oneshot::channel();
    let (mock, _completions) = start_streaming_sse_server(vec![
        vec![stream_chunk(Some(response_gate), "Done")?],
        vec![stream_chunk(Some(recovered_gate), "Recovered")?],
    ])
    .await;
    create_config_toml(home.path(), mock.uri(), "never")?;
    let socket_path = home.path().join("control/server.sock");
    let recovery_file = daemon_recovery_file_path(home.path());
    std::fs::create_dir_all(recovery_file.parent().context("snapshot parent")?)?;
    std::fs::write(&recovery_file, "invalid JSON")?;
    let mut server = spawn_server(home.path(), &socket_path)?;
    let mut client = connect_daemon_client(
        &socket_path,
        InitializeCapabilities {
            required_human_approval: false,
            experimental_api: true,
            extensions: Some(std::collections::HashMap::from([(
                "io.modelcontextprotocol/ui".into(),
                json!({"mimeTypes":["text/html"]}),
            )])),
            ..Default::default()
        },
    )
    .await?;
    assert!(!recovery_file.exists());
    let thread = start_thread(
        &mut client,
        /*id*/ 2,
        json!({
            "model":"gpt-5.2",
            "developerInstructions":"Session-only instructions",
            "dynamicTools":[{"name":"lookup_ticket","description":"Look up a ticket",
                             "inputSchema":{"type":"object","properties":{}}}]
        }),
    )
    .await?;
    for (id, method, params) in [
        (
            3,
            "skills/extraRoots/set",
            json!({"extraRoots":[home.path()]}),
        ),
        (
            4,
            "experimentalFeature/enablement/set",
            json!({"enablement":{"mcp_2026_07_28":true}}),
        ),
    ] {
        request(&mut client, id, method, params).await?;
    }
    let idle = start_thread(&mut client, /*id*/ 7, json!({})).await?;
    let cached = start_thread(&mut client, /*id*/ 8, json!({})).await?;
    request(
        &mut client,
        /*id*/ 9,
        "thread/unsubscribe",
        json!({"threadId": cached.thread.id}),
    )
    .await?;
    start_turn(&mut client, /*id*/ 5, &thread.thread.id).await?;
    wait_for_requests(&mock, /*count*/ 1).await?;
    request_shutdown(&server, &socket_path).await?;
    assert_still_running(&mut server, "active turn must finish first").await;
    release_response.send(()).expect("response is waiting");
    wait_success(&mut server).await?;
    assert_eq!(
        daemon_recovery::read_candidates(&recovery_file)?,
        [thread.thread.id.clone(), idle.thread.id.clone()]
            .into_iter()
            .collect()
    );
    let mut saved = daemon_recovery::read_candidates(&recovery_file)?;
    saved.insert("!missing".into());
    daemon_recovery::write_candidates(&recovery_file, &saved)?;
    let mut successor = spawn_server(home.path(), &socket_path)?;
    timeout(DEFAULT_READ_TIMEOUT, async {
        while recovery_file.exists() {
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await?;
    assert_eq!(mock.requests().await.len(), 1);
    assert!(!recovery_file.exists());
    let mut reconnected = connect_daemon_client(
        &socket_path,
        InitializeCapabilities {
            required_human_approval: false,
            experimental_api: true,
            extensions: Some(std::collections::HashMap::from([(
                "io.modelcontextprotocol/ui".into(),
                json!({"mimeTypes":["text/html"]}),
            )])),
            ..Default::default()
        },
    )
    .await?;
    let resumed = request(
        &mut reconnected,
        /*id*/ 2,
        "thread/resume",
        json!({
            "threadId":thread.thread.id,"excludeTurns":true
        }),
    )
    .await?;
    assert_eq!(resumed["thread"]["id"], thread.thread.id);
    timeout(DEFAULT_READ_TIMEOUT, async {
        loop {
            let loaded = request(
                &mut reconnected,
                /*id*/ 4,
                "thread/loaded/list",
                json!({}),
            )
            .await?;
            if loaded["data"]
                .as_array()
                .context("loaded IDs")?
                .contains(&json!(idle.thread.id))
            {
                return Ok::<(), anyhow::Error>(());
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await??;
    start_turn(&mut reconnected, /*id*/ 3, &thread.thread.id).await?;
    wait_for_requests(&mock, /*count*/ 2).await?;
    let requests = mock.requests().await;
    let recovered: serde_json::Value = serde_json::from_slice(&requests[1])?;
    assert_eq!(recovered["model"], "gpt-5.2");
    assert!(recovered["input"]
        .as_array()
        .context("recovered conversation")?
        .iter()
        .any(|item| item["role"] == "assistant" && item["content"].to_string().contains("Done")));
    assert!(
        recovered["tools"].to_string().contains("lookup_ticket"),
        "{recovered}"
    );
    release_recovered.send(()).expect("resumed turn is waiting");
    request_shutdown(&successor, &socket_path).await?;
    wait_success(&mut successor).await?;
    Ok(())
}

#[test_case::test_case(false; "forced_shutdown")]
#[cfg_attr(unix, test_case::test_case(true; "accepted_mail_crash"))]
#[tokio::test]
async fn managed_force_shutdown_exits_with_active_work(accepted_mail: bool) -> Result<()> {
    let home = TempDir::new()?;
    let (_release_response, response_gate) = oneshot::channel();
    let (mock, _completions) = start_streaming_sse_server(vec![
        vec![stream_chunk(Some(response_gate), "Done")?],
        vec![stream_chunk(None, "Recovered mail")?],
    ])
    .await;
    create_config_toml(home.path(), mock.uri(), "never")?;
    if accepted_mail {
        let path = home.path().join("config.toml");
        let config = std::fs::read_to_string(&path)?;
        std::fs::write(
            path,
            format!("{config}\n[features.multi_agent_v2]\nenabled = true\n"),
        )?;
    }
    let socket_path = home.path().join("control/server.sock");
    let mut server = spawn_server(home.path(), &socket_path)?;
    let mut client = connect_default_daemon_client(&socket_path).await?;
    let thread = start_thread(&mut client, /*id*/ 2, json!({})).await?;
    start_turn(&mut client, /*id*/ 3, &thread.thread.id).await?;
    wait_for_requests(&mock, /*count*/ 1).await?;
    #[cfg(unix)]
    if accepted_mail {
        use core_test_support::PathExt;

        let root = codex_protocol::ThreadId::from_string(&thread.thread.id)?;
        // Freeze the old runtime at the acceptance/admission cut. Commit the same
        // authoritative inbox operation used by send(), then kill the process:
        // no timer, receiver, or frontend can admit the seeded row before the crash.
        let sqlite =
            codex_state::SqliteConfig::new_for_testing(home.path().canonicalize()?.as_path().abs());
        let db = codex_state::StateRuntime::init(sqlite.clone(), "mock_provider".into()).await?;
        let id = codex_protocol::ResponseItemId::with_suffix("amsg_mail", uuid::Uuid::new_v4());
        let mail = codex_protocol::protocol::InterAgentCommunication::new(
            codex_protocol::AgentPath::root()
                .join("worker")
                .expect("valid worker path"),
            codex_protocol::AgentPath::root(),
            Vec::new(),
            "crash-safe worker mail".into(),
            false,
        );
        assert!(
            StdCommand::new("kill")
                .arg("-STOP")
                .arg(server.id().context("old server PID")?.to_string())
                .status()?
                .success()
        );
        db.thread_queue()
            .accept_agent_mail(
                &id,
                root,
                codex_protocol::ThreadId::new(),
                root,
                "crash-cut",
                &mail,
            )
            .await?;
        assert_eq!(db.thread_queue().pending_agent_mail(root).await?.len(), 1);
        server.kill().await?;
        assert!(!daemon_recovery_file_path(home.path()).exists());
        let mut successor = spawn_server(home.path(), &socket_path)?;
        // The accepted row alone restores and wakes its original recipient.
        wait_for_requests(&mock, 2).await?;
        let requests = mock.requests().await;
        let recovered: serde_json::Value = serde_json::from_slice(&requests[1])?;
        let messages = recovered["input"]
            .as_array()
            .context("recovered input")?
            .iter()
            .filter(|item| item["type"] == "agent_message")
            .collect::<Vec<_>>();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["id"], id.as_str());
        assert_eq!(messages[0]["author"], "/root/worker");
        assert_eq!(messages[0]["recipient"], "/root");
        assert!(
            messages[0]["content"]
                .to_string()
                .contains("crash-safe worker mail")
        );
        assert_eq!(
            db.thread_queue()
                .agent_mail(root, &id)
                .await?
                .context("origin tombstone")?
                .state,
            codex_state::AgentMailState::Admitted
        );
        successor.kill().await?;
        let mut again = spawn_server(home.path(), &socket_path)?;
        let mut reconnected = connect_default_daemon_client(&socket_path).await?;
        request(
            &mut reconnected,
            2,
            "thread/resume",
            json!({"threadId":root.to_string(),"excludeTurns":true}),
        )
        .await?;
        let (history, _, _) = codex_rollout::RolloutRecorder::load_rollout_items(
            thread.thread.path.as_ref().context("saved root history")?,
        )
        .await?;
        assert_eq!(
            history
                .iter()
                .filter(|item| matches!(item,
                    codex_rollout::RolloutItem::ResponseItem(item) if item.id() == Some(&id)
                ))
                .count(),
            1
        );
        assert_eq!(mock.requests().await.len(), 2);
        again.kill().await?;
        return Ok(());
    }
    #[cfg(not(unix))]
    let _ = accepted_mail;
    request_shutdown(&server, &socket_path).await?;
    assert_still_running(&mut server, "graceful shutdown must wait").await;
    request_shutdown(&server, &socket_path).await?;
    wait_success(&mut server).await?;
    Ok(())
}

enum SnapshotScenario {
    WriteFailure,
    Ephemeral,
    Archived,
    Child,
    Parented,
}

#[test_case::test_case(SnapshotScenario::WriteFailure)]
#[test_case::test_case(SnapshotScenario::Ephemeral)]
#[test_case::test_case(SnapshotScenario::Archived)]
#[test_case::test_case(SnapshotScenario::Child)]
#[test_case::test_case(SnapshotScenario::Parented)]
#[tokio::test]
async fn managed_shutdown_skips_nonpersistent_threads_and_tolerates_save_failure(
    scenario: SnapshotScenario,
) -> Result<()> {
    let home = TempDir::new()?;
    create_config_toml(home.path(), "http://127.0.0.1:1", "never")?;
    let source = if matches!(scenario, SnapshotScenario::Child) {
        codex_protocol::protocol::SessionSource::SubAgent(
            codex_protocol::protocol::SubAgentSource::ThreadSpawn {
                parent_thread_id: codex_protocol::ThreadId::new(),
                depth: 1,
                agent_path: None,
                agent_nickname: None,
                agent_role: None,
            },
        )
    } else {
        codex_protocol::protocol::SessionSource::Cli
    };
    let stored = if matches!(scenario, SnapshotScenario::Parented) {
        app_test_support::create_fake_parented_rollout_with_source(
            home.path(),
            "2026-09-01T12-00-00",
            "2026-09-01T12:00:00Z",
            "Saved task",
            Some("mock_provider"),
            /*git_info*/ None,
            source,
            codex_protocol::SessionId::new(),
            codex_protocol::ThreadId::new(),
        )?
    } else {
        app_test_support::create_fake_rollout_with_source(
            home.path(),
            "2026-09-01T12-00-00",
            "2026-09-01T12:00:00Z",
            "Saved task",
            Some("mock_provider"),
            /*git_info*/ None,
            source,
        )?
    };
    let socket_path = home.path().join("control/server.sock");
    let mut server = spawn_server(home.path(), &socket_path)?;
    let mut client = connect_default_daemon_client(&socket_path).await?;
    if matches!(scenario, SnapshotScenario::Ephemeral) {
        request(
            &mut client,
            /*id*/ 2,
            "thread/start",
            json!({"ephemeral":true}),
        )
        .await?;
    } else {
        request(
            &mut client,
            /*id*/ 2,
            "thread/resume",
            json!({"threadId":stored}),
        )
        .await?;
    }
    let path = daemon_recovery_file_path(home.path());
    if matches!(scenario, SnapshotScenario::WriteFailure) {
        std::fs::create_dir_all(&path)?;
    } else if matches!(scenario, SnapshotScenario::Archived) {
        request(
            &mut client,
            /*id*/ 3,
            "thread/archive",
            json!({"threadId":stored}),
        )
        .await?;
    }
    request_shutdown(&server, &socket_path).await?;
    wait_success(&mut server).await?;
    if matches!(scenario, SnapshotScenario::WriteFailure) {
        assert!(path.is_dir());
    } else {
        assert_eq!(daemon_recovery::read_candidates(&path)?, Default::default());
    }
    Ok(())
}

#[tokio::test]
async fn managed_shutdown_preserves_admitted_resume() -> Result<()> {
    let home = TempDir::new()?;
    let mock = wiremock::MockServer::start().await;
    let (mcp, control) =
        core_test_support::apps_test_server::AppsTestServer::mount_with_startup_control(&mock)
            .await?;
    let release = control.hold_next_successful_initialize();
    create_config_toml(home.path(), "http://127.0.0.1:1", "never")?;
    let config = home.path().join("config.toml");
    std::fs::write(
        &config,
        format!(
            "{}\n[mcp_servers.stalled]\nurl = {:?}\nrequired = true\nstartup_timeout_sec = 120\nhttp_headers = {{ Authorization = \"Bearer synthetic-test-token\" }}\n",
            std::fs::read_to_string(&config)?,
            format!("{}/api/codex/ps/mcp", mcp.chatgpt_base_url),
        ),
    )?;
    let id = app_test_support::create_fake_rollout(
        home.path(),
        "2026-09-01T12-00-00",
        "2026-09-01T12:00:00Z",
        "Saved task",
        Some("mock_provider"),
        /*git_info*/ None,
    )?;
    let socket = home.path().join("control/server.sock");
    let mut server = spawn_server(home.path(), &socket)?;
    let mut client = connect_default_daemon_client(&socket).await?;
    client
        .send(Message::Text(
            json!({"id":2,"method":"thread/resume","params":{"threadId":id}})
                .to_string()
                .into(),
        ))
        .await?;
    // Required MCP startup holds the admitted resume before its runtime is registered.
    timeout(DEFAULT_READ_TIMEOUT, async {
        while control.initialize_attempts() == 0 {
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .context("required MCP initialization did not begin")?;
    request_shutdown(&server, &socket).await?;
    assert_still_running(&mut server, "shutdown must wait for the admitted resume").await;
    assert!(!daemon_recovery_file_path(home.path()).exists());
    release
        .send(())
        .expect("release required MCP initialization");
    wait_success(&mut server).await?;
    assert_eq!(
        daemon_recovery::read_candidates(&daemon_recovery_file_path(home.path()))?,
        [id].into(),
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn managed_force_shutdown_exits_with_blocked_rollout_writer() -> Result<()> {
    use core_test_support::responses;

    let home = TempDir::new()?;
    let (release_spawn, spawn_gate) = oneshot::channel();
    let (_release_parent, parent_gate) = oneshot::channel();
    let (_release_child, child_gate) = oneshot::channel();
    let (mock, _completions) = start_streaming_sse_server(vec![
        vec![StreamingSseChunk {
            gate: Some(spawn_gate),
            body: responses::sse(vec![
                responses::ev_response_created("spawn-child"),
                responses::ev_function_call_with_namespace(
                    "spawn-child",
                    "wrangler_agents",
                    "spawn_agent",
                    r#"{"task_name":"child","message":"Wait here","fork_turns":"none"}"#,
                ),
                responses::ev_completed("spawn-child"),
            ]),
        }],
        vec![stream_chunk(Some(parent_gate), "Done")?],
        vec![stream_chunk(Some(child_gate), "Done")?],
    ])
    .await;
    create_config_toml(home.path(), mock.uri(), "never")?;
    let config_path = home.path().join("config.toml");
    let config = std::fs::read_to_string(&config_path)?;
    std::fs::write(
        config_path,
        format!("{config}\n[features.multi_agent_v2]\nenabled = true\n"),
    )?;
    let socket_path = home.path().join("control/server.sock");
    let mut server = spawn_server(home.path(), &socket_path)?;
    let mut client = connect_default_daemon_client(&socket_path).await?;
    let thread = start_thread(&mut client, /*id*/ 2, json!({})).await?;
    let parent = start_thread(&mut client, /*id*/ 3, json!({})).await?;
    start_turn(&mut client, /*id*/ 4, &parent.thread.id).await?;
    wait_for_requests(&mock, /*count*/ 1).await?;
    let rollout = thread
        .thread
        .path
        .context("persistent thread rollout path")?;
    assert!(
        !codex_rollout::test_support::rollout_file(&rollout).exists(),
        "idle rollout should still be deferred"
    );
    let compressed = rollout.with_extension("jsonl.zst");
    std::fs::create_dir_all(compressed.parent().context("rollout directory")?)?;
    assert!(
        StdCommand::new("mkfifo")
            .arg(&compressed)
            .status()?
            .success()
    );

    request_shutdown(&server, &socket_path).await?;
    // Opening the write end succeeds only once the real rollout writer opens
    // the compressed input. Keep it empty and open to block that writer's read.
    let _blocked_input = timeout(Duration::from_secs(10), async {
        loop {
            if let Ok(sender) = tokio::net::unix::pipe::OpenOptions::new().open_sender(&compressed)
            {
                return sender;
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .context("rollout writer did not open the blocked input")?;
    // The running parent can create a child after admissions drain. Its listener
    // needs the unload lock held by the blocked snapshot.
    release_spawn.send(()).expect("parent is waiting to spawn");
    wait_for_requests(&mock, /*count*/ 3).await?;
    assert_still_running(&mut server, "graceful shutdown must wait for the writer").await;
    request_shutdown(&server, &socket_path).await?;
    wait_success(&mut server).await?;
    Ok(())
}

#[tokio::test]
async fn managed_restart_preserves_child_result_received_during_drain() -> Result<()> {
    use core_test_support::responses;

    let home = TempDir::new()?;
    let (release_first, first_gate) = oneshot::channel();
    let (release_second, second_gate) = oneshot::channel();
    let (release_guard, guard_gate) = oneshot::channel();
    let (mock, _completions) = start_streaming_sse_server(vec![
        vec![StreamingSseChunk {
            gate: None,
            body: responses::sse(vec![
                responses::ev_response_created("spawn-child"),
                responses::ev_function_call_with_namespace(
                    "spawn-child",
                    "wrangler_agents",
                    "spawn_agent",
                    r#"{"task_name":"child","message":"Return the report","fork_turns":"none"}"#,
                ),
                responses::ev_completed("spawn-child"),
            ]),
        }],
        vec![stream_chunk(
            Some(first_gate),
            "The child report is ready.",
        )?],
        vec![stream_chunk(
            Some(second_gate),
            "The child report is ready.",
        )?],
        vec![stream_chunk(Some(guard_gate), "Guard done")?],
        vec![stream_chunk(/*gate*/ None, "Result received")?],
        vec![stream_chunk(/*gate*/ None, "Resumed")?],
    ])
    .await;
    create_config_toml(home.path(), mock.uri(), "never")?;
    let config_path = home.path().join("config.toml");
    let config = std::fs::read_to_string(&config_path)?;
    std::fs::write(
        config_path,
        format!(
            "{config}\n[features]\nwake_on_agent_messages = true\ncode_mode = false\ncode_mode_only = false\n[features.multi_agent_v2]\nenabled = true\n"
        ),
    )?;
    let socket = home.path().join("control/server.sock");
    let mut server = spawn_server(home.path(), &socket)?;
    let mut client = connect_default_daemon_client(&socket).await?;
    let parent = start_thread(&mut client, /*id*/ 2, json!({}))
        .await?
        .thread
        .id;
    start_turn(&mut client, /*id*/ 3, &parent).await?;
    wait_for_requests(&mock, /*count*/ 3).await?;
    // Either the parent's continuation or the child can reach the mock first.
    // Release only the parent, leaving the child's final result gated.
    let requests = mock.requests().await;
    let first: serde_json::Value = serde_json::from_slice(&requests[1])?;
    let first_is_parent = first["input"]
        .as_array()
        .context("model input")?
        .iter()
        .any(|item| item["type"] == "function_call_output" && item["call_id"] == "spawn-child");
    let (release_parent, release_child) = if first_is_parent {
        (release_first, release_second)
    } else {
        (release_second, release_first)
    };
    release_parent.send(()).expect("parent response is waiting");
    timeout(DEFAULT_READ_TIMEOUT, async {
        loop {
            let read = request(
                &mut client,
                /*id*/ 4,
                "thread/read",
                json!({"threadId":parent,"includeTurns":false}),
            )
            .await?;
            if read["thread"]["status"]["type"] == "idle" {
                break;
            }
            tokio::task::yield_now().await;
        }
        Ok::<(), anyhow::Error>(())
    })
    .await??;
    let loaded = request(&mut client, /*id*/ 5, "thread/loaded/list", json!({})).await?;
    let child = loaded["data"]
        .as_array()
        .context("loaded threads")?
        .iter()
        .find(|id| **id != json!(parent))
        .context("child thread")?
        .clone();
    let guard = start_thread(&mut client, /*id*/ 6, json!({}))
        .await?
        .thread
        .id;
    start_turn(&mut client, /*id*/ 7, &guard).await?;
    wait_for_requests(&mock, /*count*/ 4).await?;
    request_shutdown(&server, &socket).await?;
    // Fence drain admission before the child finishes. The unrelated turn keeps
    // the daemon alive, independently of turn-publication timing.
    timeout(DEFAULT_READ_TIMEOUT, async {
        loop {
            if let Err(error) = request(&mut client, /*id*/ 8, "thread/start", json!({})).await {
                assert!(
                    error.to_string().contains("Server is draining"),
                    "{error:#}"
                );
                break;
            }
        }
        Ok::<(), anyhow::Error>(())
    })
    .await??;
    release_child.send(()).expect("child response is waiting");
    timeout(DEFAULT_READ_TIMEOUT, async {
        loop {
            let read = request(
                &mut client,
                /*id*/ 9,
                "thread/read",
                json!({"threadId":child,"includeTurns":false}),
            )
            .await?;
            if read["thread"]["status"]["type"] == "idle" {
                break;
            }
            tokio::task::yield_now().await;
        }
        Ok::<(), anyhow::Error>(())
    })
    .await??;
    assert_still_running(&mut server, "guard turn must keep drain open").await;
    release_guard.send(()).expect("guard response is waiting");
    wait_success(&mut server).await?;

    let previous_requests = mock.requests().await.len();
    let mut successor = spawn_server(home.path(), &socket)?;
    let mut client = connect_default_daemon_client(&socket).await?;
    request(
        &mut client,
        /*id*/ 2,
        "thread/resume",
        json!({"threadId":parent,"excludeTurns":true}),
    )
    .await?;
    start_turn(&mut client, /*id*/ 3, &parent).await?;
    wait_for_requests(&mock, previous_requests + 1).await?;
    let requests = mock.requests().await;
    let resumed: serde_json::Value =
        serde_json::from_slice(requests.last().context("resumed request")?)?;
    let results: Vec<_> = resumed["input"]
        .as_array()
        .context("resumed input")?
        .iter()
        .filter(|item| item["type"] == "agent_message" && item["author"] == "/root/child")
        .map(|item| item["content"].clone())
        .collect();
    successor.kill().await?;
    assert_eq!(
        results,
        vec![json!([{
            "type": "input_text",
            "text": "Message Type: FINAL_ANSWER\nTask name: /root\nSender: /root/child\nPayload:\nThe child report is ready.",
        }])],
        "child result must survive an actual restart"
    );
    Ok(())
}

pub(super) async fn wait_success(server: &mut Child) -> Result<()> {
    anyhow::ensure!(
        timeout(Duration::from_secs(10), server.wait())
            .await??
            .success(),
        "server did not exit successfully"
    );
    Ok(())
}

async fn assert_still_running(server: &mut Child, message: &str) {
    assert!(
        timeout(Duration::from_millis(300), server.wait())
            .await
            .is_err(),
        "{message}"
    );
}

#[test_case::test_case("running")]
#[test_case::test_case("plan")]
#[test_case::test_case("read_only")]
#[test_case::test_case("stricter_config")]
#[test_case::test_case("different_environment")]
#[test_case::test_case("legacy_snapshot")]
#[test_case::test_case("completed")]
#[test_case::test_case("canceled")]
#[test_case::test_case("compacting")]
#[tokio::test]
async fn managed_shutdown_records_interrupted_turn(outcome: &str) -> Result<()> {
    let home = TempDir::new()?;
    let (release, gate) = oneshot::channel();
    let (release_compaction, compaction_gate) = oneshot::channel();
    let (mock, _completions) = start_streaming_sse_server(vec![
        vec![stream_chunk(Some(gate), "Original")?],
        vec![stream_chunk(Some(compaction_gate), "Compacted")?],
    ])
    .await;
    create_config_toml(home.path(), mock.uri(), "never")?;
    let socket = home.path().join("control/server.sock");
    let mut server = spawn_server(home.path(), &socket)?;
    let mut client = connect_daemon_client(
        &socket,
        InitializeCapabilities {
            experimental_api: true,
            ..Default::default()
        },
    )
    .await?;
    let thread = start_thread(&mut client, /*id*/ 2, json!({})).await?;
    let local_environment = thread
        .thread
        .environments
        .as_ref()
        .and_then(|environments| environments.first())
        .cloned();
    let id = thread.thread.id;
    let mode = if outcome == "plan" { "plan" } else { "default" };
    let schema = json!({"type":"object","properties":{},"additionalProperties":false});
    let turn = request(
        &mut client,
        /*id*/ 3,
        "turn/start",
        json!({
            "threadId":id,"input":[{"type":"text","text":"Do the work"}],"outputSchema":schema,
            "sandboxPolicy": match outcome {
                "read_only" => json!({"type":"readOnly"}),
                "stricter_config" => json!({"type":"workspaceWrite","writableRoots":[],"networkAccess":false,"excludeTmpdirEnvVar":false,"excludeSlashTmp":false}),
                _ => serde_json::Value::Null,
            },
            "collaborationMode":{"mode":mode,"settings":{"model":"mock-model","reasoning_effort":null,"developer_instructions":null}}
        }),
    )
    .await?;
    wait_for_requests(&mock, /*count*/ 1).await?;
    match outcome {
        "completed" => {
            release.send(()).expect("original request is waiting");
            wait_for_completion(&mut client).await?;
        }
        "canceled" => {
            request(
                &mut client,
                /*id*/ 4,
                "turn/interrupt",
                json!({"threadId":id,"turnId":turn["turn"]["id"]}),
            )
            .await?;
        }
        "compacting" => {
            request(
                &mut client,
                /*id*/ 4,
                "thread/compact/start",
                json!({"threadId":id}),
            )
            .await?;
            wait_for_requests(&mock, /*count*/ 2).await?;
        }
        "running"
        | "plan"
        | "read_only"
        | "stricter_config"
        | "different_environment"
        | "legacy_snapshot" => {}
        _ => unreachable!(),
    }
    request_shutdown(&server, &socket).await?;
    let path = daemon_recovery_file_path(home.path());
    timeout(DEFAULT_READ_TIMEOUT, async {
        while !path.exists() {
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await?;
    let interrupted = !matches!(outcome, "completed" | "canceled" | "compacting");
    let expected = if interrupted {
        [(
            id.clone(),
            daemon_recovery::RecoveryTurn {
                reason: daemon_recovery::RecoveryReason::Interrupted,
                prompt_cache_ttl: None,
                turn_id: turn["turn"]["id"].as_str().context("turn ID")?.to_string(),
                client_turn_id: None,
                output_schema: Some(schema.clone()),
                service_tier: Some("default".into()),
                cyber_access_program: None,
                local_environment,
            },
        )]
        .into()
    } else {
        Default::default()
    };
    assert_eq!(
        daemon_recovery::read_snapshot(&path)?,
        daemon_recovery::RecoverySnapshot {
            paid_children: Default::default(),
            loaded: [id.clone()].into(),
            turns: expected,
        }
    );
    // Existing binaries can still read the candidate array and ignore the metadata entry.
    let legacy: std::collections::BTreeSet<String> =
        serde_json::from_slice(&std::fs::read(&path)?)?;
    assert!(legacy.contains(&id));
    if server.try_wait()?.is_none() {
        server.kill().await?;
    }
    if !interrupted {
        return Ok(());
    }
    let client_turn_id = "caller/turn:017";
    if outcome == "running" {
        let mut snapshot = daemon_recovery::read_snapshot(&path)?;
        snapshot
            .turns
            .get_mut(&id)
            .context("interrupted turn")?
            .client_turn_id = Some(client_turn_id.to_owned());
        daemon_recovery::write_snapshot(&path, &snapshot)?;
        // A prior recovery can append an older turn's abort after this turn started.
        codex_rollout::append_rollout_item_to_path(
            thread.thread.path.as_ref().context("rollout path")?,
            &serde_json::from_value(json!({
                "type":"event_msg",
                "payload":{"type":"turn_aborted","turn_id":"older-turn","reason":"interrupted"}
            }))?,
        )
        .await?;
    }
    if outcome == "read_only" {
        let config = home.path().join("config.toml");
        let contents = std::fs::read_to_string(&config)?;
        std::fs::write(
            config,
            contents.replace(
                "sandbox_mode = \"read-only\"",
                "default_permissions = \":workspace\"",
            ),
        )?;
    }
    if matches!(outcome, "different_environment" | "legacy_snapshot") {
        let mut snapshot = daemon_recovery::read_snapshot(&path)?;
        let saved = snapshot.turns.get_mut(&id).context("interrupted turn")?;
        if outcome == "legacy_snapshot" {
            saved.local_environment = None;
        } else {
            saved
                .local_environment
                .as_mut()
                .context("local environment")?
                .environment_id = "remote".into();
        }
        daemon_recovery::write_snapshot(&path, &snapshot)?;
    }
    let mut successor = spawn_server(home.path(), &socket)?;
    if !matches!(outcome, "running" | "plan" | "read_only") {
        let mut client = connect_default_daemon_client(&socket).await?;
        timeout(DEFAULT_READ_TIMEOUT, async {
            loop {
                let loaded =
                    request(&mut client, /*id*/ 2, "thread/loaded/list", json!({})).await?;
                if loaded["data"]
                    .as_array()
                    .context("loaded IDs")?
                    .contains(&json!(id))
                {
                    break;
                }
                sleep(Duration::from_millis(25)).await;
            }
            Ok::<(), anyhow::Error>(())
        })
        .await??;
        // Resume serializes with the ongoing daemon restore, so the recovery attempt has finished.
        request(
            &mut client,
            /*id*/ 3,
            "thread/resume",
            json!({"threadId":id,"excludeTurns":true}),
        )
        .await?;
        let response = request(
            &mut client,
            /*id*/ 2,
            "thread/read",
            json!({"threadId":id,"includeTurns":true}),
        )
        .await?;
        assert_eq!(response["thread"]["status"]["type"], "idle");
        assert_eq!(mock.requests().await.len(), 1);
        successor.kill().await?;
        return Ok(());
    }
    // Recovery starts without a client, then its internal message survives reconnect.
    wait_for_requests(&mock, /*count*/ 2).await?;
    let mut client = connect_default_daemon_client(&socket).await?;
    request(
        &mut client,
        /*id*/ 2,
        "thread/resume",
        json!({"threadId":id,"excludeTurns":true}),
    )
    .await?;
    let response = request(
        &mut client,
        /*id*/ 3,
        "thread/read",
        json!({"threadId":id,"includeTurns":true}),
    )
    .await?;
    let statuses: Vec<_> = response["thread"]["turns"]
        .as_array()
        .context("turns")?
        .iter()
        .filter(|turn| turn["id"] != "older-turn")
        .map(|turn| turn["status"].clone())
        .collect();
    assert_eq!(statuses, vec![json!("interrupted"), json!("inProgress")]);
    if outcome == "running" {
        let original_turn_id = turn["turn"]["id"].as_str().context("turn ID")?;
        let (items, _, _) = RolloutRecorder::load_rollout_items(
            thread.thread.path.as_deref().context("rollout path")?,
        )
        .await?;
        let abort = items.iter().find_map(|item| match item.event_msg() {
            Some(EventMsg::TurnAborted(event))
                if event.turn_id.as_deref() == Some(original_turn_id) =>
            {
                Some(event)
            }
            _ => None,
        });
        let continued_start = items.iter().rev().find_map(|item| match item.event_msg() {
            Some(EventMsg::TurnStarted(event)) if event.turn_id != original_turn_id => Some(event),
            _ => None,
        });
        assert_eq!(
            (
                abort
                    .context("persisted interrupted turn")?
                    .client_turn_id
                    .as_deref(),
                continued_start
                    .context("persisted continuation turn")?
                    .turn_attribution
                    .as_ref()
                    .and_then(|attribution| attribution.client_turn_id.as_deref()),
            ),
            (Some(client_turn_id), None)
        );
    }
    release_compaction
        .send(())
        .expect("continuation is waiting");
    timeout(DEFAULT_READ_TIMEOUT, async {
        loop {
            let response = request(
                &mut client,
                /*id*/ 3,
                "thread/read",
                json!({"threadId":id,"includeTurns":true}),
            )
            .await?;
            let turns = response["thread"]["turns"].as_array().context("turns")?;
            if let Some(continued) = turns.last()
                && continued["status"] == "completed"
            {
                assert_ne!(continued["id"], turn["turn"]["id"]);
                assert!(
                    continued["items"]
                        .as_array()
                        .context("items")?
                        .iter()
                        .all(|item| item["type"] != "userMessage")
                );
                break;
            }
            sleep(Duration::from_millis(25)).await;
        }
        Ok::<(), anyhow::Error>(())
    })
    .await??;
    let requests = mock.requests().await;
    assert_eq!(requests.len(), 2);
    let body: serde_json::Value = serde_json::from_slice(&requests[1])?;
    assert_eq!(body["text"]["format"]["schema"], schema);
    let input = body["input"].to_string();
    assert!(
        input.contains("Do the work") && input.contains("Continue the unfinished work"),
        "{input}"
    );
    let plan = codex_prompts::ResolvedModelMessages::bundled()
        .collaboration_modes()
        .plan
        .text();
    let plan_block = format!("<collaboration_mode>{plan}</collaboration_mode>");
    let has_plan = body["input"]
        .as_array()
        .context("request input")?
        .iter()
        .filter(|item| item["role"] == "developer")
        .filter_map(|item| item["content"].as_array())
        .flatten()
        .any(|part| part["text"].as_str() == Some(plan_block.as_str()));
    assert_eq!(has_plan, mode == "plan");
    successor.kill().await?;
    Ok(())
}

fn stream_chunk(gate: Option<oneshot::Receiver<()>>, body: &str) -> Result<StreamingSseChunk> {
    Ok(StreamingSseChunk {
        gate,
        body: create_final_assistant_message_sse_response(body)?,
    })
}

async fn wait_for_requests(
    mock: &core_test_support::streaming_sse::StreamingSseServer,
    count: usize,
) -> Result<()> {
    timeout(Duration::from_secs(5), mock.wait_for_request_count(count)).await?;
    Ok(())
}

async fn start_turn(
    websocket: &mut WebSocketStream<UnixStream>,
    id: i64,
    thread_id: impl serde::Serialize,
) -> Result<()> {
    request(
        websocket,
        id,
        "turn/start",
        json!({"threadId":thread_id,"input":[{"type":"text","text":"Hello"}]}),
    )
    .await?;
    Ok(())
}

async fn start_thread(
    websocket: &mut WebSocketStream<UnixStream>,
    id: i64,
    params: serde_json::Value,
) -> Result<ThreadStartResponse> {
    Ok(serde_json::from_value(
        request(websocket, id, "thread/start", params).await?,
    )?)
}

async fn connect_default_daemon_client(socket_path: &Path) -> Result<WebSocketStream<UnixStream>> {
    connect_daemon_client(socket_path, InitializeCapabilities::default()).await
}

pub(super) async fn connect_daemon_client(
    socket_path: &Path,
    capabilities: InitializeCapabilities,
) -> Result<WebSocketStream<UnixStream>> {
    connect_initialized(socket_path, capabilities, "daemon_recovery_test", "0.1.0").await
}

pub(super) fn spawn_server(home: &Path, socket_path: &Path) -> Result<Child> {
    spawn_server_with_stderr(home, socket_path, Stdio::null())
}

pub(super) fn spawn_server_with_stderr(
    home: &Path,
    socket_path: &Path,
    stderr: Stdio,
) -> Result<Child> {
    let binary = codex_utils_cargo_bin::cargo_bin("codex-app-server")?;
    Ok(Command::new(binary)
        .args(["--listen", &format!("unix://{}", socket_path.display())])
        .args(DEFAULT_APP_SERVER_TEST_ARGS)
        .env("CODEX_HOME", home)
        // Match TestAppServer's isolation from the host's managed configuration.
        .env(
            "CODEX_APP_SERVER_MANAGED_CONFIG_PATH",
            home.join("managed_config.toml"),
        )
        .current_dir(home)
        .arg("--managed-daemon")
        .env(
            codex_app_server_transport::DAEMON_SHUTDOWN_SOCKET_ENV,
            socket_path,
        )
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(stderr)
        .kill_on_drop(true)
        .spawn()?)
}

#[cfg(unix)]
pub(super) async fn request_shutdown(server: &Child, _socket_path: &Path) -> Result<()> {
    let pid = server.id().context("server pid")?;
    let status = StdCommand::new("kill")
        .arg("-TERM")
        .arg(pid.to_string())
        .status()?;
    anyhow::ensure!(status.success(), "failed to signal server {pid}: {status}");
    Ok(())
}

#[cfg(windows)]
async fn request_shutdown(server: &Child, socket_path: &Path) -> Result<()> {
    let pid = server.id().context("server pid")?.to_string();
    timeout(DEFAULT_READ_TIMEOUT, async {
        let stream = UnixStream::connect(socket_path).await?;
        let (mut websocket, _) = client_async("ws://localhost/daemon/shutdown", stream).await?;
        websocket.send(Message::Text(pid.clone().into())).await?;
        let reply = websocket
            .next()
            .await
            .context("missing shutdown acknowledgment")??;
        assert_eq!(reply, Message::Text(pid.into()));
        websocket.close(None).await?;
        Ok(())
    })
    .await?
}

async fn connect_initialized(
    socket_path: &Path,
    capabilities: InitializeCapabilities,
    client_name: &str,
    client_version: &str,
) -> Result<WebSocketStream<UnixStream>> {
    let mut websocket = timeout(DEFAULT_READ_TIMEOUT, async {
        loop {
            if let Ok(stream) = UnixStream::connect(socket_path).await
                && let Ok((websocket, _)) = client_async("ws://localhost/", stream).await
            {
                return websocket;
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .context("server did not open its control socket")?;
    request(
        &mut websocket,
        /*id*/ 1,
        "initialize",
        json!({"clientInfo":{"name":client_name,"version":client_version},"capabilities":capabilities}),
    )
    .await?;
    websocket
        .send(Message::Text(
            json!({"method":"initialized"}).to_string().into(),
        ))
        .await?;
    Ok(websocket)
}

pub(super) async fn request(
    websocket: &mut WebSocketStream<UnixStream>,
    id: i64,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    websocket
        .send(Message::Text(
            json!({"id":id,"method":method,"params":params})
                .to_string()
                .into(),
        ))
        .await?;
    timeout(DEFAULT_READ_TIMEOUT, async {
        loop {
            let frame = websocket.next().await.context("socket closed")??;
            let Message::Text(text) = frame else { continue };
            match serde_json::from_str::<JSONRPCMessage>(&text)? {
                JSONRPCMessage::Response(response) if response.id == RequestId::Integer(id) => {
                    return Ok(response.result);
                }
                JSONRPCMessage::Error(error) if error.id == RequestId::Integer(id) => {
                    anyhow::bail!("{}: {}", method, error.error.message);
                }
                _ => {}
            }
        }
    })
    .await
    .context("timed out waiting for app-server response")?
}
