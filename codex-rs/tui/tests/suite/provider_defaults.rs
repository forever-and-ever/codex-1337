//! Resume and fork discover history across providers through the real CLI and app server.

use super::focus_palette::PtyCodex;
use super::focus_palette::socket_home;
use super::focus_palette::write_test_config;
use anyhow::Context;
use anyhow::Result;
use anyhow::bail;
use anyhow::ensure;
use app_test_support::create_fake_rollout;
use app_test_support::rollout_path;
use codex_app_server_protocol::JSONRPCMessage;
use codex_app_server_protocol::JSONRPCRequest;
use codex_protocol::ThreadId;
use core_test_support::responses;
use futures::SinkExt;
use futures::StreamExt;
use std::io::Write;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;
use tokio::net::UnixListener;
use tokio::net::UnixStream;
use tokio::task::JoinSet;
use tokio_tungstenite::tungstenite::Message;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn history_lookup_spans_providers_with_local_and_embedded_servers() -> Result<()> {
    let cwd = codex_utils_cargo_bin::repo_root()?;
    for action in ["agents", "resume", "fork"] {
        for (embedded, last, explicit_remote) in [
            (false, false, false),
            (true, action == "resume", false),
            (false, true, true),
        ] {
            if action == "agents" && (embedded || last) {
                continue;
            }
            let model = responses::start_sse_server().await;
            let model_url = model.uri();
            let home = socket_home()?;
            write_test_config(home.path(), &cwd)?;
            let config_path = home.path().join("config.toml");
            let config = std::fs::read_to_string(&config_path)?.replace(
                "features.daemon_auto_start = false",
                "features.daemon_auto_start = false\nfeatures.api_key_model_discovery = false",
            );
            std::fs::write(
                config_path,
                format!(
                    "openai_base_url = '{model_url}/v1'\n\
                     tui.resume_cwd = 'session'\n\
                     tui.status_line = ['thread-id']\n\
                     tui.disable_paste_burst = true\n\
                     tui.keymap.global.open_agents = ['f12']\n\
                     {config}\n[model_providers.server-provider]\nname = 'Server provider'\n\
                     base_url = '{model_url}/v1'\nwire_api = 'responses'\n\
                     requires_openai_auth = false\n[projects.'/']\ntrust_level = 'trusted'\n"
                ),
            )?;
            let mut saved = Vec::new();
            for (hour, provider, preview) in [
                ("10", "openai", "Client provider history"),
                ("11", "server-provider", "Server provider history"),
            ] {
                let timestamp = format!("2025-01-02T{hour}-00-00");
                let id = create_fake_rollout(
                    home.path(),
                    &timestamp,
                    &format!("2025-01-02T{hour}:00:00Z"),
                    preview,
                    Some(provider),
                    /*git_info*/ None,
                )?;
                // The PTY passes -C. Keep this provider-selection fixture in its saved directory.
                let path = rollout_path(home.path(), &timestamp, &id);
                let contents = std::fs::read_to_string(&path)?;
                let (meta, events) = contents
                    .split_once('\n')
                    .context("missing session metadata")?;
                let mut meta: serde_json::Value = serde_json::from_str(meta)?;
                meta["payload"]["cwd"] = serde_json::to_value(&cwd)?;
                // --last orders the fixtures by the timestamps set by create_fake_rollout.
                let modified = path.metadata()?.modified()?;
                let mut file = std::fs::File::create(path)?;
                write!(file, "{meta}\n{events}")?;
                file.set_modified(modified)?;
                saved.push(id);
            }
            let (mut daemon, remote_endpoint) = super::unix_daemon::start(
                home.path(),
                &["-c", "model_provider=\"server-provider\""],
            )
            .await?;
            let mut args = vec![action];
            if last || embedded {
                args.push("--all");
            }
            if embedded {
                args.push("--no-daemon");
            }
            if last {
                args.push("--last");
            }
            if explicit_remote {
                args.extend(["--remote", remote_endpoint.as_str()]);
            }
            let mut terminal = PtyCodex::start_cli(&cwd, home, &args)?;
            terminal
                .wait_for_screen("Server provider history")
                .with_context(|| format!("provider history invocation: {args:?}"))?;
            let source = if last {
                ensure!(
                    !terminal.screen_contains("Account and model settings are unavailable"),
                    "{args:?}: unsolicited settings warning on history activation; screen:\n{}",
                    terminal.screen_contents()
                );
                &saved[1]
            } else {
                terminal.wait_for_screen(if action == "fork" {
                    "Fork a conversation"
                } else {
                    "Agent command center"
                })?;
                terminal.wait_for_screen("Client provider history")?;
                let pre_choice = model
                    .received_requests()
                    .await
                    .context("model requests not recorded")?;
                ensure!(
                    pre_choice
                        .iter()
                        .all(|request| !request.url.path().ends_with("/responses")),
                    "{args:?}: browsing contacted the model before selection"
                );
                // The default selection is the newer thread. Explicitly choose the other one
                // so the receipt detects falling back to the default selection or to --last.
                if action == "agents" {
                    terminal.write_input(b"\x1bmb")?;
                    terminal.wait_for_screen("[b] Server provider history")?;
                }
                terminal.write_input(b"\x1b[B\r")?;
                &saved[0]
            };
            terminal.wait_for_screen("OpenAI Codex")?;
            if action == "fork" {
                terminal.wait_for_screen("Thread forked from")?;
                let screen = terminal.screen_contents();
                let provenance = screen
                    .lines()
                    .find(|line| line.contains("Thread forked from"))
                    .context("missing fork provenance")?;
                ensure!(provenance.contains(source), "{args:?}: {provenance}");
                let attached = screen
                    .lines()
                    .rev()
                    .find_map(|line| {
                        line.split_whitespace()
                            .find_map(|word| ThreadId::from_string(word).ok())
                    })
                    .with_context(|| format!("{args:?}: missing attached thread ID:\n{screen}"))?;
                ensure!(
                    !saved.contains(&attached.to_string()),
                    "{args:?}: fork attached an existing thread: {attached}"
                );
            } else {
                terminal.wait_for_screen(source)?;
                if !last {
                    let draft = "keep this unsent browser draft";
                    terminal.write_input(draft.as_bytes())?;
                    terminal.wait_for_screen(draft)?;
                    if action == "agents" {
                        terminal.write_input(b"\x1bma")?;
                        terminal.wait_for_screen("[a]")?;
                        terminal.write_input(b"\x1bjb")?;
                        terminal.wait_for_screen(&saved[1])?;
                        terminal.wait_for_screen("[b]")?;
                        terminal.write_input(b"\x1bja")?;
                        terminal.wait_for_screen(source)?;
                        terminal.wait_for_screen(draft)?;
                    }
                    terminal.write_input(b"\x1b[24~")?;
                    terminal.wait_for_screen("Agent command center")?;
                    terminal.write_input(b"\x0f")?;
                    terminal.wait_for_screen("This directory")?;
                    ensure!(
                        !terminal.screen_contains(draft),
                        "browser showed the chat draft"
                    );
                    terminal.write_input(b"\x1b")?;
                    terminal.wait_for_screen(draft)?;
                    terminal.wait_for_screen(source).with_context(|| {
                        format!("{args:?}: Esc did not restore the selected thread and draft")
                    })?;
                    ensure!(
                        terminal.screen_contains(draft),
                        "{args:?}: restoring {source} lost its draft; screen:\n{}",
                        terminal.screen_contents()
                    );
                    if action == "agents" {
                        terminal.write_input(b"\x1b[24~")?;
                        terminal.wait_for_screen("[b] Server provider history")?;
                        terminal.write_input(b"\x1bjb")?;
                        terminal.wait_for_screen_matching("jump from Agents", |screen| {
                            !screen.contains("Agent command center")
                                && screen.contains(&saved[1])
                                && screen.contains("[b]")
                        })?;
                        terminal.write_input(b"\x1bma")?;
                        terminal.wait_for_screen_matching("reassigned mark", |screen| {
                            screen.contains("[a]") && !screen.contains("[b]")
                        })?;
                        terminal.write_input(b"\x1bma")?;
                        terminal.wait_for_screen_matching("cleared mark", |screen| {
                            screen.contains(&saved[1])
                                && !screen.contains("[a]")
                                && !screen.contains("[b]")
                        })?;
                    }
                }
            }
            drop(terminal);
            daemon.kill().await?;
            daemon.wait().await?;
            let requests = model
                .received_requests()
                .await
                .context("model requests not recorded")?;
            for request in requests
                .iter()
                .filter(|request| request.url.path().ends_with("/responses"))
            {
                // A committed resume/fork can prewarm a connection, but has no turn to send.
                ensure!(
                    request.method.as_str() == "GET"
                        && request.body.is_empty()
                        && request
                            .headers
                            .get("x-codex-turn-metadata")
                            .is_some_and(|metadata| {
                                serde_json::from_slice::<serde_json::Value>(metadata.as_bytes())
                                    .is_ok_and(|metadata| {
                                        metadata["request_kind"] == "prewarm"
                                            && metadata["turn_id"] == ""
                                    })
                            }),
                    "{args:?}: attachment unexpectedly submitted model input ({})",
                    request.method
                );
            }
        }
    }

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn startup_history_routes_prompt_and_defers_selected_account() -> Result<()> {
    const PROMPT: &str = "Send this startup prompt to the chosen destination";
    const REPLY: &str = "Startup prompt received by model";
    let workspace = tempfile::tempdir()?;
    let cwd = workspace.path().canonicalize()?;
    for (choose, route) in [
        (b"\r".as_slice(), "thread/resume"),
        (b"\x1b", "thread/start"),
    ] {
        let model = responses::start_sse_server().await;
        let _response = responses::mount_sse_once_match(
            &model,
            |request: &wiremock::Request| {
                request.body_json::<serde_json::Value>().is_ok_and(|body| {
                    body["input"].as_array().is_some_and(|inputs| {
                        inputs.iter().any(|input| {
                            input["role"] == "user"
                                && input["content"].as_array().is_some_and(|spans| {
                                    spans.iter().any(|span| span["text"] == PROMPT)
                                })
                        })
                    })
                })
            },
            responses::sse(vec![
                responses::ev_assistant_message("startup-reply", REPLY),
                responses::ev_completed("startup"),
            ]),
        )
        .await;
        let home = socket_home()?;
        write_test_config(home.path(), &cwd)?;
        let config_path = home.path().join("config.toml");
        let config = std::fs::read_to_string(&config_path)?;
        std::fs::write(
            config_path,
            format!(
                "openai_base_url = '{}/v1'\ncli_auth_credentials_store = 'file'\n\
                 features.api_key_model_discovery = false\nfeatures.enable_request_compression = false\ntui.resume_cwd = 'session'\n\
                 {config}\n[projects.'/']\ntrust_level = 'trusted'\n",
                model.uri(),
            ),
        )?;
        std::fs::write(
            home.path().join("auth.json"),
            r#"{"OPENAI_API_KEY":"history-startup-test","tokens":null,"last_refresh":null}"#,
        )?;
        let saved = create_fake_rollout(
            home.path(),
            "2025-01-02T10-00-00",
            "2025-01-02T10:00:00Z",
            "Startup history witness",
            Some("openai"),
            /*git_info*/ None,
        )?;
        let (mut daemon, daemon_endpoint) = super::unix_daemon::start(home.path(), &[]).await?;
        let socket = home.path().join("history-wire.sock");
        let listener = UnixListener::bind(&socket)?;
        let endpoint = format!("unix://{}", socket.display());
        let upstream = daemon_endpoint
            .strip_prefix("unix://")
            .context("app server did not return a Unix endpoint")?
            .to_owned();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let mut recorders = JoinSet::new();
        recorders.spawn(record_history_browser_connection(
            listener,
            upstream,
            Arc::clone(&requests),
        ));

        let mut terminal = PtyCodex::start_cli(
            &cwd,
            home,
            &["resume", "--all", "--remote", &endpoint, "--prompt", PROMPT],
        )?;
        terminal.wait_for_screen("Agent command center")?;
        terminal.wait_for_screen("Startup history witness")?;
        {
            let requests = requests.lock().unwrap();
            ensure!(
                requests.iter().all(|request| {
                    let params = request.params.as_ref();
                    match request.method.as_str() {
                        // An unscoped login-status check is not a conversation account read.
                        "account/read" => params.is_none_or(|params| {
                            params["threadId"].is_null() && params["newThread"].is_null()
                        }),
                        "model/list" | "thread/start" | "thread/resume" | "thread/fork"
                        | "turn/start" => false,
                        _ => true,
                    }
                }),
                "opening history prefetched a conversation account/catalog or sent input: {requests:?}"
            );
        }

        terminal.write_input(choose)?;
        if let Err(error) = terminal.wait_for_screen(REPLY) {
            let requests = model.received_requests().await;
            return Err(error).context(format!(
                "{route}: model request count {:?}",
                requests.as_ref().map(Vec::len)
            ));
        }
        terminal.exit_with_input(b"\x04")?;
        let Some(recorded) =
            tokio::time::timeout(Duration::from_secs(5), recorders.join_next()).await?
        else {
            bail!("history wire recorder did not run");
        };
        recorded??;
        daemon.kill().await?;
        daemon.wait().await?;

        let requests = requests.lock().unwrap();
        let lifecycle: Vec<_> = requests
            .iter()
            .filter(|request| {
                matches!(
                    request.method.as_str(),
                    "thread/start" | "thread/resume" | "thread/fork" | "turn/start" | "turn/steer"
                )
            })
            .collect();
        ensure!(
            lifecycle
                .iter()
                .map(|request| request.method.as_str())
                .eq([route, "turn/start"]),
            "startup input was lost, replayed, or routed through another thread: {lifecycle:?}"
        );
        let turn = lifecycle[1]
            .params
            .as_ref()
            .context("missing startup turn")?;
        let destination = turn["threadId"]
            .as_str()
            .context("missing startup turn destination")?;
        ensure!(
            turn["input"][0]["text"] == PROMPT,
            "startup prompt changed: {turn}"
        );
        ensure!(
            ThreadId::from_string(destination).is_ok()
                && (destination == saved) == (route == "thread/resume"),
            "{route} used the wrong prompt destination: {destination}"
        );
        if route == "thread/resume" {
            ensure!(
                lifecycle[0]
                    .params
                    .as_ref()
                    .is_some_and(|params| params["threadId"] == saved),
                "resume did not select the displayed rollout"
            );
            ensure!(
                requests
                    .iter()
                    .all(|request| match request.method.as_str() {
                        "account/read" => request.params.as_ref().is_none_or(|params| {
                            params["newThread"].is_null()
                                && (params["threadId"].is_null() || params["threadId"] == saved)
                        }),
                        "model/list" => request
                            .params
                            .as_ref()
                            .is_some_and(|params| params["threadId"] == saved),
                        _ => true,
                    }),
                "saved selection used another conversation's account or catalog: {requests:?}"
            );
        } else {
            ensure!(
                requests.iter().any(|request| {
                    request.method == "account/read"
                        && request
                            .params
                            .as_ref()
                            .is_some_and(|params| params["newThread"].is_object())
                }),
                "fresh selection never resolved its account"
            );
        }
    }
    Ok(())
}

async fn record_history_browser_connection(
    listener: UnixListener,
    upstream: String,
    requests: Arc<Mutex<Vec<JSONRPCRequest>>>,
) -> Result<()> {
    let mut client = loop {
        let (stream, _) = listener.accept().await?;
        // A socket-probe connection need not send a WebSocket handshake.
        if let Ok(socket) = tokio_tungstenite::accept_async(stream).await {
            break socket;
        }
    };
    let upstream = UnixStream::connect(upstream).await?;
    let (mut server, _) = tokio_tungstenite::client_async("ws://localhost/rpc", upstream).await?;
    loop {
        tokio::select! {
            frame = client.next() => {
                let Some(Ok(frame)) = frame else { break };
                if frame.is_close() { break; }
                if let Message::Text(text) = &frame
                    && let JSONRPCMessage::Request(request) = serde_json::from_str(text)?
                {
                    requests.lock().unwrap().push(request);
                }
                server.send(frame).await?;
            }
            frame = server.next() => {
                let Some(Ok(frame)) = frame else { break };
                if frame.is_close() { break; }
                client.send(frame).await?;
            }
        }
    }
    Ok(())
}
