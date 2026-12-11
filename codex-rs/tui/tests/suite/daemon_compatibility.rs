//! Exercises daemon compatibility recovery through real TUI startup.

use super::focus_palette::PtyCodex;
use super::focus_palette::prepare_timed_startup;
use super::focus_palette::socket_home;
use anyhow::Context;
use anyhow::Result;
use anyhow::bail;
use anyhow::ensure;
use codex_app_server_protocol::InitializeResponse;
use codex_app_server_protocol::JSONRPCMessage;
use futures::SinkExt;
use futures::StreamExt;
use serde_json::json;
use tokio::net::UnixListener;
use tokio::net::UnixStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

async fn read_version_probe_message(
    probe: &mut WebSocketStream<UnixStream>,
) -> Result<JSONRPCMessage> {
    let frame = probe
        .next()
        .await
        .context("daemon version probe disconnected")??;
    Ok(serde_json::from_str(frame.to_text()?)?)
}

enum FeatureOverride {
    Enable,
    Disable,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn incompatible_daemon_can_run_embedded_for_explicitly_enabled_feature() -> Result<()> {
    FeatureOverride::Enable.check_embedded_fallback().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn incompatible_daemon_can_run_embedded_for_explicitly_disabled_feature() -> Result<()> {
    FeatureOverride::Disable.check_embedded_fallback().await
}

impl FeatureOverride {
    async fn check_embedded_fallback(self) -> Result<()> {
        let enabled = matches!(self, Self::Enable);
        let workspace = tempfile::tempdir()?;
        let cwd = workspace.path().canonicalize()?;
        let home = socket_home()?;
        prepare_timed_startup(home.path(), &cwd).await?;
        let config_path = home.path().join("config.toml");
        let config = std::fs::read_to_string(&config_path)?;
        std::fs::write(
            config_path,
            format!("tui.status_line = ['run-state']\n{config}"),
        )?;
        let socket = codex_app_server_client::app_server_control_socket_path(home.path())?;
        std::fs::create_dir_all(
            socket
                .parent()
                .context("missing control socket directory")?,
        )?;
        let listener = UnixListener::bind(socket.as_path())?;
        let initialize = InitializeResponse {
            user_agent: "daemon-test/0.0.0".into(),
            codex_home: home.path().try_into()?,
            platform_family: std::env::consts::FAMILY.into(),
            platform_os: std::env::consts::OS.into(),
            server_build_revision: None,
            thread_coordination: None,
        };
        let server = tokio::spawn(async move {
            let mut socket = loop {
                let (stream, _) = listener.accept().await?;
                if let Ok(socket) = tokio_tungstenite::accept_async(stream).await {
                    break socket;
                }
            };
            // The reload host keeps its compatibility connection alive while the TUI
            // worker probes the daemon on a second socket. Serve both concurrently.
            let compatibility_initialize = initialize.clone();
            let compatibility = tokio::spawn(async move {
                while let Some(Ok(Message::Text(text))) = socket.next().await {
                    let JSONRPCMessage::Request(request) = serde_json::from_str(&text)? else {
                        continue;
                    };
                    let response = match request.method.as_str() {
                        "initialize" => {
                            json!({"id": request.id, "result": compatibility_initialize})
                        }
                        "config/read" => {
                            json!({"id": request.id, "result": {"config": {}, "layers": []}})
                        }
                        "configRequirements/read" => {
                            json!({"id": request.id, "result": {"requirements": null}})
                        }
                        "experimentalFeature/list" => {
                            json!({"id": request.id, "result": {"data": [{
                        "name": "api_key_model_discovery", "stage": "stable",
                        "displayName": null, "description": null, "announcement": null,
                        "enabled": !enabled, "defaultEnabled": true,
                    }], "nextCursor": null}})
                        }
                        _ => panic!("unexpected request: {}", request.method),
                    };
                    socket
                        .send(Message::Text(response.to_string().into()))
                        .await?;
                }
                Ok::<_, anyhow::Error>(())
            });
            // Recovery checks the daemon version on a new connection before offering a choice.
            let (stream, _) = listener.accept().await?;
            let mut probe = tokio_tungstenite::accept_async(stream).await?;
            let JSONRPCMessage::Request(request) = read_version_probe_message(&mut probe).await?
            else {
                bail!("expected initialize request from the daemon version probe");
            };
            ensure!(
                request.method == "initialize"
                    && request.params.as_ref().is_some_and(
                        |params| params["clientInfo"]["name"] == "codex_app_server_daemon"
                    ),
                "expected the daemon version probe after the compatibility check",
            );
            let response = json!({"id": request.id, "result": initialize});
            probe
                .send(Message::Text(response.to_string().into()))
                .await?;
            let initialized = read_version_probe_message(&mut probe).await?;
            ensure!(
                matches!(initialized, JSONRPCMessage::Notification(n) if n.method == "initialized"),
                "daemon version probe did not acknowledge initialize",
            );
            Ok::<_, anyhow::Error>((listener.into_std()?, compatibility))
        });
        let feature = format!("features.api_key_model_discovery={enabled}");
        // The PTY grants emergency embedded mode; a disabled reason must not veto that grant.
        let mut terminal = PtyCodex::start(&cwd, home, &["-c", &feature])?;
        terminal.wait_for_screen("Background server has incompatible feature settings")?;
        let (_listener, compatibility) =
            tokio::time::timeout(std::time::Duration::from_secs(/*secs*/ 5), server)
                .await
                .with_context(|| {
                    format!(
                        "daemon version probe did not complete:\n{}",
                        terminal.screen_contents()
                    )
                })???;
        terminal.write_input(b"1")?;
        terminal.wait_for_startup()?;
        terminal.wait_for_screen("warning")?;
        terminal.write_input(b"\x14")?;
        let (snapshot, warning_end) = match self {
            Self::Enable => (
                "daemon_feature_mismatch",
                "api_key_model_discovery to be enabled.",
            ),
            Self::Disable => (
                "daemon_override_mismatch",
                "api_key_model_discovery to be disabled.",
            ),
        };
        terminal.wait_for_screen(warning_end)?;
        let screen = terminal.screen_contents();
        let warning = screen
            .lines()
            .find(|line| line.contains("Running without the shared background server"))
            .context("missing warning line")?
            .trim();
        insta::assert_snapshot!(snapshot, warning);
        terminal.write_input(b"\x14")?;
        terminal.wait_for_live_composer()?;
        // Submit the command as one paste event, not a partially buffered key burst.
        terminal.write_input(b"\x1b[200~/status\x1b[201~")?;
        terminal.wait_for_screen("/status")?;
        terminal.write_input(b"\r")?;
        terminal.wait_for_screen("Model:")?;
        ensure!(!terminal.screen_contains("unix://"));
        drop(terminal);
        tokio::time::timeout(std::time::Duration::from_secs(5), compatibility).await???;
        Ok(())
    }
}
