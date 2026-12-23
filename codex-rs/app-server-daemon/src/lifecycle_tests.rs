use std::time::Duration;

use anyhow::Context;
use anyhow::Result;
use futures::SinkExt;
use futures::StreamExt;
use pretty_assertions::assert_eq;
use tempfile::TempDir;
use tokio::task::JoinHandle;

use crate::Daemon;

fn managed_daemon(home: &TempDir) -> Result<Daemon> {
    let standalone = home.path().join("packages/standalone");
    let release = standalone.join("releases/1.0.0");
    std::fs::create_dir_all(&release)?;
    codex_utils_cargo_bin::write_executable(
        &release.join("codex"),
        r#"#!/bin/sh
if [ "$1" = --version ]; then echo codex 1.0.0; exit; fi
if [ "$3" = --help ]; then exit; fi
printf '%s\n' "$@" > "${0%/*}/launch-args"
exec sleep 30
"#,
    )?;
    std::os::unix::fs::symlink("releases/1.0.0", standalone.join("current"))?;
    let state = home.path().join("app-server-daemon");
    std::fs::create_dir(&state)?;
    std::fs::write(state.join("app-server.stderr.log"), b"")?;
    Ok(Daemon {
        caller: crate::Caller::LifecycleCommand,
        socket_path: home.path().join("app-server-control/server.sock"),
        pid_file: state.join("app-server.pid"),
        update_pid_file: state.join("app-server-updater.pid"),
        operation_lock_file: state.join("daemon.lock"),
        settings_file: state.join("settings.json"),
        managed_codex_bin: standalone.join("current/codex"),
    })
}

async fn test_control_server(
    daemon: &Daemon,
    home: &std::path::Path,
) -> Result<JoinHandle<Result<()>>> {
    std::fs::create_dir_all(daemon.socket_path.parent().context("socket parent")?)?;
    let mut listener = codex_uds::UnixListener::bind(&daemon.socket_path).await?;
    let response = tokio_tungstenite::tungstenite::Message::Text(
        serde_json::json!({"id": 1, "result": {
            "userAgent": "codex_app_server_daemon/1.0.0",
            "codexHome": home, "platformFamily": "unix", "platformOs": std::env::consts::OS,
        }})
        .to_string()
        .into(),
    );
    Ok(tokio::spawn(async move {
        loop {
            let mut socket = tokio_tungstenite::accept_async(listener.accept().await?).await?;
            socket.next().await.context("initialize request")??;
            socket.send(response.clone()).await?;
            socket.next().await.context("initialized notification")??;
        }
    }))
}

async fn stop_control_server(server: JoinHandle<Result<()>>) -> Result<()> {
    server.abort();
    match server.await {
        Err(error) if error.is_cancelled() => Ok(()),
        result => result?,
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn readiness_waits_for_a_slow_managed_daemon() {
    let home = TempDir::new().unwrap();
    let daemon = managed_daemon(&home).unwrap();
    let settings = crate::settings::DaemonSettings::default();
    let backend = crate::backend::pid_backend(daemon.backend_paths(&settings));
    backend.start().await.unwrap();

    tokio::time::pause();
    // The process is alive but has no listening socket throughout the first deadline.
    let error = daemon.wait_until_ready().await.unwrap_err();
    assert_eq!(
        crate::telemetry::StartError::from(error).failure_reason(),
        "readiness_timeout"
    );
    let (ready, listener) = tokio::join!(daemon.wait_until_ready(), async {
        // Model a cold start that takes longer than the old Linux readiness deadline.
        tokio::time::sleep(Duration::from_secs(15)).await;
        tokio::time::resume();
        test_control_server(&daemon, home.path()).await
    });
    backend.stop().await.unwrap();
    stop_control_server(listener.unwrap()).await.unwrap();
    assert_eq!(ready.unwrap().app_server_version, "1.0.0");
}

#[tokio::test]
async fn daemon_start_and_restart_preserve_launch_features() {
    for features in [
        std::collections::BTreeMap::new(),
        std::collections::BTreeMap::from([
            ("api_key_model_discovery".to_string(), true),
            ("code_mode_host".to_string(), false),
        ]),
    ] {
        let home = TempDir::new().unwrap();
        let daemon = managed_daemon(&home).unwrap();
        let args_path = daemon.managed_codex_bin.with_file_name("launch-args");
        std::fs::write(
            &daemon.settings_file,
            r#"{"featureOverrides":{"auth_elicitation":true}}"#,
        )
        .unwrap();
        let control = async {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(/*secs*/ 10);
            while !args_path.exists() {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "daemon did not launch"
                );
                tokio::time::sleep(Duration::from_millis(/*millis*/ 20)).await;
            }
            test_control_server(&daemon, home.path()).await
        };
        let (started, server) = tokio::join!(daemon.start(&features), control);
        assert_eq!(started.unwrap().status, crate::LifecycleStatus::Started);
        assert_eq!(
            daemon.load_settings().await.unwrap().feature_overrides,
            features
        );
        let expected = if features.is_empty() {
            "app-server\n--listen\nunix://\n--analytics-default-enabled\n--managed-daemon\n"
        } else {
            "app-server\n--listen\nunix://\n--analytics-default-enabled\n-c\nfeatures.api_key_model_discovery=true\n-c\nfeatures.code_mode_host=false\n--managed-daemon\n"
        };
        assert_eq!(std::fs::read_to_string(&args_path).unwrap(), expected);
        let reused = daemon
            .start(&std::collections::BTreeMap::from([(
                "api_key_model_discovery".to_string(),
                false,
            )]))
            .await
            .unwrap();
        assert_eq!(reused.status, crate::LifecycleStatus::AlreadyRunning);
        assert_eq!(
            daemon.load_settings().await.unwrap().feature_overrides,
            features
        );
        assert_eq!(std::fs::read_to_string(&args_path).unwrap(), expected);
        std::fs::remove_file(&args_path).unwrap();
        let restarted = daemon.restart(&std::collections::BTreeMap::new()).await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(/*secs*/ 10);
        while std::fs::read_to_string(&args_path).ok().as_deref() != Some(expected)
            && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(/*millis*/ 20)).await;
        }
        let args = std::fs::read_to_string(args_path);
        daemon.stop().await.unwrap();
        stop_control_server(server.unwrap()).await.unwrap();
        assert_eq!(restarted.unwrap().status, crate::LifecycleStatus::Restarted);
        assert_eq!(args.unwrap(), expected);
    }
}

#[tokio::test]
async fn confirmed_feature_restart_preserves_ownership_and_skips_matching_settings() {
    use crate::LifecycleStatus;
    use std::collections::BTreeMap;

    for managed in [true, false] {
        let home = TempDir::new().unwrap();
        let daemon = managed_daemon(&home).unwrap();
        std::fs::write(&daemon.settings_file,
            r#"{"featureOverrides":{"auth_elicitation":true,"api_key_model_discovery":true},"updater":{"autoUpdateEnabled":false},"shutdownGraceSeconds":0}"#
        ).unwrap();
        let original = daemon.load_settings().await.unwrap();
        if managed {
            daemon.start_managed_backend(&original).await.unwrap();
        }
        let server = test_control_server(&daemon, home.path()).await.unwrap();
        let _lock = daemon.acquire_operation_lock().await.unwrap();
        let requested = BTreeMap::from([
            ("api_key_model_discovery".to_string(), false),
            ("mcp_oauth_refresh_coordination".to_string(), true),
        ]);
        if managed {
            // Hide the selection without removing the script the spawned shell still needs.
            let selected_package = daemon.managed_codex_bin.parent().unwrap();
            let saved_package = selected_package.with_extension("saved");
            std::fs::rename(selected_package, &saved_package).unwrap();
            let error = daemon
                .restart_with_features_locked(&requested)
                .await
                .unwrap_err();
            std::fs::rename(saved_package, selected_package).unwrap();
            assert!(
                error.to_string().contains("daemon executable not found"),
                "{error:#}"
            );
            assert_eq!(daemon.load_settings().await.unwrap(), original);
        }
        let result = daemon.restart_with_features_locked(&requested).await;
        if managed {
            assert_eq!(result.unwrap().status, LifecycleStatus::Restarted);
            let pid = std::fs::read(&daemon.pid_file).unwrap();
            let mut expected = original;
            expected.feature_overrides.extend(requested.clone());
            assert_eq!(daemon.load_settings().await.unwrap(), expected);
            assert_eq!(
                daemon
                    .restart_with_features_locked(&requested)
                    .await
                    .unwrap()
                    .status,
                LifecycleStatus::AlreadyRunning
            );
            assert_eq!(std::fs::read(&daemon.pid_file).unwrap(), pid);
            daemon.stop().await.unwrap();
        } else {
            assert!(
                result
                    .unwrap_err()
                    .to_string()
                    .contains("no running managed daemon")
            );
            assert_eq!(daemon.load_settings().await.unwrap(), original);
        }
        stop_control_server(server).await.unwrap();
    }
}
