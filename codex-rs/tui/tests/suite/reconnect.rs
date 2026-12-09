//! Drives automatic reconnect through the real binary and terminal event loop.

use super::focus_palette::PtyCodex;
use super::focus_palette::socket_home;
use super::focus_palette::write_test_config;
use anyhow::Context;
use anyhow::Result;
use anyhow::ensure;
use codex_app_server_protocol::InitializeResponse;
use codex_app_server_protocol::JSONRPCMessage;
use futures::SinkExt;
use futures::StreamExt;
use pretty_assertions::assert_eq;
use serde_json::json;
use std::time::Duration;
use std::time::Instant;
use tokio::net::UnixListener;
use tokio_tungstenite::tungstenite::Message;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn automatic_reconnect_restores_draft_and_routes_new_notifications() -> Result<()> {
    // Use a workspace without project-specific permission requirements.
    let workspace = tempfile::tempdir()?;
    let workspace_path = workspace.path().canonicalize()?;
    let codex_home = socket_home()?;
    write_test_config(codex_home.path(), &workspace_path)?;
    let config_path = codex_home.path().join("config.toml");
    let config = std::fs::read_to_string(&config_path)?.replace(
        "model = \"gpt-5.6-terra\"",
        "model = \"stale-client-model\"",
    );
    std::fs::write(
        config_path,
        format!("{config}\n[tui]\nstatus_line = [\"thread-id\"]\n"),
    )?;
    let initialize = serde_json::to_value(InitializeResponse {
        user_agent: format!("reconnect-pty/{}", env!("CARGO_PKG_VERSION")),
        codex_home: codex_home.path().try_into()?,
        platform_family: std::env::consts::FAMILY.into(),
        platform_os: std::env::consts::OS.into(),
        server_build_revision: None,
        thread_coordination: None,
    })?;
    let socket = codex_app_server_client::app_server_control_socket_path(codex_home.path())?;
    std::fs::create_dir_all(socket.parent().unwrap())?;
    let listener = UnixListener::bind(socket.as_path())?;
    let (disconnect_tx, mut disconnect_rx) = tokio::sync::oneshot::channel();
    let (restore_tx, restore_rx) = tokio::sync::oneshot::channel();
    let (complete_tx, mut complete_rx) = tokio::sync::oneshot::channel();
    let (submitted_tx, submitted_rx) = tokio::sync::oneshot::channel();
    let server_cwd = workspace_path.clone();
    let id = "00000000-0000-0000-0000-000000000001";
    let server = tokio::spawn(async move {
        let mut methods = Vec::new();
        let mut restore_rx = Some(restore_rx);
        let mut recovered_completed = false;
        let mut submitted_tx = Some(submitted_tx);
        let thread = json!({
            "id": id, "sessionId": id, "preview": "", "ephemeral": false,
            "modelProvider": "openai", "createdAt": 1, "updatedAt": 2,
            "status": {"type": "active", "activeFlags": []}, "cwd": server_cwd,
            "cliVersion": "0.0.0", "source": "cli", "turns": [{"id": "running", "items": [], "status": "inProgress", "error": null}]
        });
        const FAILING_RESUMES: usize = 5;
        let mut recovery_resumes = 0;
        for connection in 0..FAILING_RESUMES + 2 {
            let mut socket = loop {
                let (stream, _) = listener.accept().await?;
                // Startup probes the default daemon socket before opening its WebSocket.
                if let Ok(socket) = tokio_tungstenite::accept_async(stream).await {
                    break socket;
                }
            };
            let mut recovered = false;
            loop {
                let frame = tokio::select! {
                    _ = &mut complete_rx, if recovered && !recovered_completed => {
                        recovered_completed = true;
                        socket.send(Message::Text(json!({
                            "method": "turn/completed", "params": {
                                "threadId": id, "turn": {"id": "running", "status": "completed", "error": null,
                                    "items": [{"type": "agentMessage", "id": "completed-item", "text": "Recovered turn completed."}]}
                            }
                        }).to_string().into())).await?;
                        continue;
                    }
                    _ = &mut disconnect_rx, if connection == 0 => {
                        socket.close(/*msg*/ None).await?;
                        break;
                    }
                    frame = socket.next() => frame,
                };
                let Some(Ok(Message::Text(text))) = frame else {
                    break;
                };
                let JSONRPCMessage::Request(request) = serde_json::from_str(&text)? else {
                    continue;
                };
                methods.push(request.method.clone());
                if connection > 0
                    && request.method == "initialize"
                    && let Some(restore_rx) = restore_rx.take()
                {
                    restore_rx.await?;
                }
                // Each retry opens a new transport. Fail through the original five-attempt limit.
                let resuming = connection > 0 && request.method == "thread/resume";
                if resuming {
                    recovery_resumes += 1;
                }
                if resuming && recovery_resumes <= FAILING_RESUMES {
                    socket
                        .send(Message::Text(
                            json!({"id": request.id, "error": {
                                "code": -32600,
                                "message": "Server is draining; retry after reconnecting",
                                "data": {"reason": "serverShuttingDown"}
                            }})
                            .to_string()
                            .into(),
                        ))
                        .await?;
                    break;
                }
                let result = match request.method.as_str() {
                    "initialize" => initialize.clone(),
                    // An older daemon can omit the client's default-disabled features.
                    "experimentalFeature/list" => {
                        json!({"data": (["api_key_model_discovery", "code_mode_host", "auth_elicitation"].map(|name| json!({
                        "name": name, "stage": "stable", "displayName": null,
                        "description": null, "announcement": null,
                        "enabled": true, "defaultEnabled": true,
                    }))), "nextCursor": null})
                    }
                    "account/read" => {
                        json!({"account": {"type": "apiKey"}, "requiresOpenaiAuth": false})
                    }
                    "model/list" => {
                        json!({"data": [], "nextCursor": null, "modelProvider": "openai"})
                    }
                    "config/read" => {
                        let params = request.params.as_ref().unwrap();
                        assert_eq!(params["cwd"], server_cwd.to_string_lossy().as_ref());
                        json!({"config": {"model": "gpt-5.6-terra", "model_provider": "openai",
                        "tui": {"status_line": ["thread-id"]}, "projects": {
                        server_cwd.to_string_lossy(): {"trust_level": "trusted"}
                    }}, "origins": {}, "layers": []})
                    }
                    "configRequirements/read" => json!({"requirements": null}),
                    "thread/start" | "thread/resume" => {
                        let starting = request.method == "thread/start";
                        if !starting {
                            let params = request.params.as_ref().unwrap();
                            assert_eq!(
                                json!([
                                    params["approvalPolicy"],
                                    params["sandbox"],
                                    params["permissions"]
                                ]),
                                json!([null, null, null])
                            );
                        }
                        let mut attached = thread.clone();
                        if starting {
                            attached["status"] = json!({"type": "idle"});
                            attached["turns"] = json!([]);
                        }
                        json!({"thread": attached, "model": "gpt-5.6-terra", "modelProvider": "openai",
                            "cwd": server_cwd, "approvalPolicy": if starting { "on-request" } else { "never" }, "approvalsReviewer": "user",
                            "sandbox": {"type": if starting { "readOnly" } else { "workspaceWrite" }}, "reasoningEffort": null})
                    }
                    "turn/start" => {
                        let params = request.params.as_ref().unwrap();
                        assert_eq!(
                            params["input"][0]["text"],
                            if connection == 0 {
                                "begin"
                            } else {
                                "preserved-draft!"
                            }
                        );
                        assert_eq!(
                            json!([
                                params["approvalPolicy"],
                                params["sandboxPolicy"],
                                params["permissions"]
                            ]),
                            json!(["on-request", {"type": "readOnly", "networkAccess": false}, null])
                        );
                        let turn_id = if connection == 0 { "running" } else { "fresh" };
                        json!({"turn": {"id": turn_id, "items": [], "status": "inProgress", "error": null}})
                    }
                    "thread/read" => json!({"thread": thread}),
                    "thread/goal/get" => json!({"goal": null}),
                    "skills/list" => json!({"data": []}),
                    _ => {
                        socket
                            .send(Message::Text(
                                json!({"id": request.id, "error": {
                                    "code": -32601, "message": "method not found"
                                }})
                                .to_string()
                                .into(),
                            ))
                            .await?;
                        continue;
                    }
                };
                socket
                    .send(Message::Text(
                        json!({"id": request.id, "result": result})
                            .to_string()
                            .into(),
                    ))
                    .await?;
                if request.method == "turn/start" && recovered {
                    submitted_tx.take().unwrap().send(()).unwrap();
                }
                if connection == 0 && request.method == "turn/start" {
                    socket
                        .send(Message::Text(
                            json!({
                                "method": "item/agentMessage/delta", "params": {
                                    "threadId": id, "turnId": "running", "itemId": "initial-item",
                                    "delta": "initial-notification-before-reconnect\n"
                                }
                            })
                            .to_string()
                            .into(),
                        ))
                        .await?;
                    socket
                        .send(Message::Text(
                            json!({
                                "method": "item/completed", "params": {
                                    "threadId": id, "turnId": "running", "completedAtMs": 0,
                                    "item": {"type": "agentMessage", "id": "initial-item",
                                        "text": "initial-notification-before-reconnect\n"}
                                }
                            })
                            .to_string()
                            .into(),
                        ))
                        .await?;
                }
                if resuming {
                    recovered = true;
                    // Keep the recovered turn running: its output must appear without waiting
                    // for turn/completed or rebuilding the transcript.
                    socket
                        .send(Message::Text(
                            json!({
                                "method": "item/agentMessage/delta", "params": {
                                    "threadId": id, "turnId": "running", "itemId": "live-item",
                                    "delta": "fresh-notification-after-reconnect\n"
                                }
                            })
                            .to_string()
                            .into(),
                        ))
                        .await?;
                    // Fullscreen publishes immutable completed items, not legacy inline deltas.
                    socket
                        .send(Message::Text(
                            json!({
                                "method": "item/completed", "params": {
                                    "threadId": id, "turnId": "running", "completedAtMs": 0,
                                    "item": {"type": "agentMessage", "id": "live-item",
                                        "text": "fresh-notification-after-reconnect\n"}
                                }
                            })
                            .to_string()
                            .into(),
                        ))
                        .await?;
                }
            }
        }
        Ok::<_, anyhow::Error>(methods)
    });
    let mut terminal = PtyCodex::start(
        &workspace_path,
        codex_home,
        &[
            "--sandbox",
            "read-only",
            "--ask-for-approval",
            "on-request",
            "--prompt",
            "begin",
        ],
    )?;
    // Bare startup opens the command center; the explicit prompt creates the initial task.
    terminal.wait_for_startup()?;
    let mut disconnect_tx = Some(disconnect_tx);
    let mut restore_tx = Some(restore_tx);
    for expected in [
        "initial-notification-before-reconnect",
        "preserved-draft",
        "Reconnecting",
        "preserved-draft!",
        "fresh-notification-after-reconnect",
    ] {
        terminal
            .wait_for_screen(expected)
            .with_context(|| format!("waiting for reconnect step {expected}"))?;
        match expected {
            "initial-notification-before-reconnect" => terminal.write_input(b"preserved-draft")?,
            "preserved-draft" => {
                disconnect_tx.take().unwrap().send(()).unwrap();
            }
            "Reconnecting" => terminal.write_input(b"!")?,
            "preserved-draft!" => {
                restore_tx.take().unwrap().send(()).unwrap();
            }
            _ => {}
        }
    }
    // A PTY read can expose the history write before the same terminal update redraws the
    // composer. Wait for both pieces in the same parsed screen before checking recovery.
    let deadline = Instant::now() + Duration::from_secs(/*secs*/ 30);
    while !(terminal.screen_contains("preserved-draft!")
        && terminal.screen_contains("fresh-notification-after-reconnect"))
        && Instant::now() < deadline
    {
        terminal.read_output(Duration::from_millis(/*millis*/ 20))?;
    }
    ensure!(
        terminal.screen_contains("preserved-draft!")
            && terminal.screen_contains("fresh-notification-after-reconnect"),
        "draft and notification did not remain visible after recovery; screen:\n{}",
        terminal.screen_contents()
    );
    complete_tx.send(()).unwrap();
    terminal.wait_for_screen("Recovered turn completed.")?;
    terminal.write_input(b"\r")?;
    // Keep draining redraws so a full PTY cannot block the TUI before it submits.
    let submitted = tokio::time::timeout(Duration::from_secs(/*secs*/ 10), submitted_rx);
    tokio::pin!(submitted);
    loop {
        tokio::select! {
            result = &mut submitted => break result??,
            _ = tokio::time::sleep(Duration::from_millis(/*millis*/ 20)) => {
                terminal.read_output(Duration::ZERO)?;
            }
        }
    }
    drop(terminal);
    let methods = tokio::time::timeout(Duration::from_secs(/*secs*/ 5), server).await???;
    assert_eq!(
        methods
            .iter()
            .filter(|method| *method == "thread/resume")
            .count(),
        6 // Five failed resumes on discarded transports, then recovery.
    );
    assert_eq!(
        methods
            .iter()
            .filter(|method| *method == "turn/start")
            .count(),
        2
    );
    Ok(())
}
