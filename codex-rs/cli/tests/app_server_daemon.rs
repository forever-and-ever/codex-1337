//! Managed daemon lifecycle through the public CLI, using isolated standalone fixtures.
#![cfg(unix)]

#[path = "app_server_daemon/support.rs"]
mod support;

use support::TestDaemon;

use std::process::Command;
use std::process::Stdio;
use std::time::Duration;
use std::time::Instant;

use anyhow::Context;
use anyhow::Result;
use anyhow::ensure;
use pretty_assertions::assert_eq;
use serde_json::Value;

#[test]
fn managed_daemon_restarts_from_deleted_working_directory() -> Result<()> {
    let daemon = TestDaemon::new()?;
    let project = daemon.home.path().join("project");
    std::fs::create_dir(&project)?;
    let started = daemon
        .command()
        .current_dir(&project)
        .args(["app-server", "daemon", "start"])
        .output()?;
    ensure!(
        started.status.success(),
        "{}",
        String::from_utf8_lossy(&started.stderr)
    );
    let old_pid = daemon.pid("app-server.pid")?;

    // Delete the restart caller's cwd without changing the test process's cwd.
    let restarted = Command::new("/bin/sh")
        .args([
            "-c",
            "rmdir \"$1\" && exec \"$2\" app-server daemon restart",
            "restart",
        ])
        .arg(&project)
        .arg(&daemon.codex)
        .current_dir(&project)
        .env("CODEX_HOME", daemon.home.path())
        .output()?;
    ensure!(
        restarted.status.success(),
        "{}",
        String::from_utf8_lossy(&restarted.stderr)
    );
    let restarted: Value = serde_json::from_slice(&restarted.stdout)?;
    assert_eq!(restarted["status"], "restarted");
    assert_ne!(daemon.pid("app-server.pid")?, old_pid);
    assert_eq!(daemon.lifecycle("version")?["status"], "running");
    Ok(())
}

#[test]
fn start_applies_feature_overrides_only_when_launching() -> Result<()> {
    let daemon = TestDaemon::new()?;
    let settings_path = daemon.home.path().join("app-server-daemon/settings.json");
    std::fs::write(
        &settings_path,
        br#"{"updater":{"autoUpdateEnabled":false}}"#,
    )?;
    let mut previous_pid = None;
    for (prefer_mxc, expected_status) in [(true, "started"), (false, "alreadyRunning")] {
        let output = daemon
            .command()
            .args(["app-server", "daemon", "start", "-c"])
            .arg(format!("features.prefer_mxc={prefer_mxc}"))
            .output()?;
        ensure!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let output: Value = serde_json::from_slice(&output.stdout)?;
        assert_eq!(output["status"], expected_status);
        let settings: Value = serde_json::from_slice(&std::fs::read(&settings_path)?)?;
        assert_eq!(
            settings["featureOverrides"],
            serde_json::json!({"prefer_mxc": true})
        );
        let pid = daemon.pid("app-server.pid")?;
        if let Some(previous_pid) = previous_pid {
            assert_eq!(pid, previous_pid);
        }
        previous_pid = Some(pid);
    }
    Ok(())
}

#[test]
fn explicit_restart_applies_feature_overrides_and_preserves_saved_settings() -> Result<()> {
    let daemon = TestDaemon::new()?;
    let settings_path = daemon.home.path().join("app-server-daemon/settings.json");
    std::fs::write(
        &settings_path,
        serde_json::to_vec(&serde_json::json!({
            "shutdownGraceSeconds": 0,
            "updater": { "autoUpdateEnabled": false },
            "featureOverrides": {
                "api_key_model_discovery": false,
                "auth_elicitation": true,
                "retired_toggle": true,
                "guardianv3.shadow_enabled": false,
                "connectors": true,
                "apps": true
            }
        }))?,
    )?;
    let mut previous_pid = None;
    // Start from a stopped daemon, change running settings, and restart again
    // with omitted flags. Every explicit restart replaces the process.
    for (args, discovery) in [
        (
            vec![
                "--enable",
                "api_key_model_discovery",
                "--disable",
                "connectors",
                "-c",
                "features.network_proxy.enabled=false",
                "-c",
                "features.send_message_to_user_async.root_agent=true",
            ],
            true,
        ),
        (vec!["--disable", "api_key_model_discovery"], false),
        (vec!["-c", "features.api_key_model_discovery=true"], true),
        (vec![], true),
    ] {
        let output = daemon
            .command()
            .args(["app-server", "daemon", "restart"])
            .args(args)
            .output()?;
        ensure!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let output: Value = serde_json::from_slice(&output.stdout)?;
        assert_eq!(output["status"], "restarted");
        let pid = output["pid"].as_u64().context("restarted daemon PID")?;
        assert_ne!(Some(pid), previous_pid);
        previous_pid = Some(pid);
        let settings: Value = serde_json::from_slice(&std::fs::read(&settings_path)?)?;
        assert_eq!(
            settings["featureOverrides"],
            serde_json::json!({
                "api_key_model_discovery": discovery,
                "auth_elicitation": true,
                "retired_toggle": true,
                "guardianv3.shadow_enabled": false,
                "apps": false,
                "network_proxy": false,
                "send_message_to_user_async": true
            })
        );
        assert_eq!(settings["updater"]["autoUpdateEnabled"], false);
    }
    // Non-toggle config keys must fail before stopping the daemon or saving settings.
    let saved_settings = std::fs::read(&settings_path)?;
    let mut errors = String::new();
    for action in ["start", "restart"] {
        let output = daemon
            .command()
            .args(["app-server", "daemon", action, "--enable", "tool_registry"])
            .output()?;
        assert!(!output.status.success());
        errors.push_str(&String::from_utf8(output.stderr)?);
        assert_eq!(std::fs::read(&settings_path)?, saved_settings);
        assert_eq!(Some(u64::from(daemon.pid("app-server.pid")?)), previous_pid);
    }
    insta::assert_snapshot!(
        errors,
        @"
        Error: daemon start requires a boolean feature toggle: tool_registry
        Error: daemon restart requires a boolean feature toggle: tool_registry
        "
    );
    assert_eq!(daemon.lifecycle("version")?["status"], "running");
    Ok(())
}

#[test]
fn package_ownership_check_does_not_start_an_updater() -> Result<()> {
    let daemon = TestDaemon::new()?;
    let output = daemon
        .command()
        .args([
            "app-server",
            "daemon",
            "pid-update-loop",
            "--check-package-ownership",
        ])
        .output()?;
    ensure!(
        output.status.success(),
        "ownership check failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    for args in [
        &["pid-update-loop"][..],
        &["pid-update-loop", "--restore-release", "1.0.0"],
        &[
            "pid-update-loop",
            "--check-package-ownership",
            "--restore-release",
            "1.0.0",
        ],
    ] {
        let output = daemon
            .command()
            .args(["app-server", "daemon"])
            .args(args)
            .output()?;
        assert!(!output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stderr)
                .contains("public daemon updates would replace Codex 1337")
        );
    }
    let state = daemon.home.path().join("app-server-daemon");
    assert!(!state.join("app-server-updater.pid").exists());
    assert!(!state.join("daemon-updater.pid").exists());
    Ok(())
}

#[test]
fn managed_start_succeeds_when_updater_record_is_invalid() -> Result<()> {
    let daemon = TestDaemon::new()?;
    let state_dir = daemon.home.path().join("app-server-daemon");
    std::fs::create_dir_all(&state_dir)?;
    std::fs::write(state_dir.join("app-server-updater.pid"), "not a PID record")?;

    assert_eq!(daemon.lifecycle("start")?["status"], "started");
    let server_pid = daemon.pid("app-server.pid")?;
    assert_eq!(daemon.lifecycle("start")?["status"], "alreadyRunning");
    assert_eq!(daemon.pid("app-server.pid")?, server_pid);
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn managed_daemon_starts_without_gnu_ps() -> Result<()> {
    let daemon = TestDaemon::new()?;
    // Simulate BusyBox rejecting the ps arguments, only for these CLI processes.
    std::os::unix::fs::symlink("/bin/false", daemon.home.path().join("ps"))?;
    let path = std::env::join_paths(std::iter::once(daemon.home.path().to_owned()).chain(
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
    ))?;
    for (action, expected) in [
        ("start", "started"),
        ("version", "running"),
        ("stop", "stopped"),
    ] {
        let output = daemon
            .command()
            .env("PATH", &path)
            .args(["app-server", "daemon", action])
            .output()?;
        ensure!(
            output.status.success(),
            "daemon {action} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let response: Value = serde_json::from_slice(&output.stdout)?;
        assert_eq!(response["status"], expected);
        if action == "start" {
            let records = daemon.home.path().join("app-server-daemon");
            let record: Value =
                serde_json::from_slice(&std::fs::read(records.join("app-server.pid"))?)?;
            assert_eq!(record["processStartTime"], "");
            assert!(record["processIdentity"].is_object());
            assert!(!records.join("app-server-updater.pid").exists());
        }
    }
    Ok(())
}

#[test]
fn unmanaged_app_server_does_not_launch_updater() -> Result<()> {
    let mut daemon = TestDaemon::new()?;
    daemon.unmanaged = Some(
        daemon
            .command()
            .args(["app-server", "--listen", "unix://"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?,
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    while !daemon
        .command()
        .args(["app-server", "daemon", "version"])
        .output()?
        .status
        .success()
    {
        ensure!(Instant::now() < deadline, "app server did not become ready");
        std::thread::sleep(Duration::from_millis(50));
    }

    let output = daemon.lifecycle("start")?;
    assert_eq!(output["status"], "alreadyRunning");
    assert_eq!(output["backend"], Value::Null);
    assert!(
        !daemon
            .home
            .path()
            .join("app-server-daemon/app-server-updater.pid")
            .exists()
    );
    Ok(())
}

#[test]
fn manual_update_rejects_an_unowned_installation() -> Result<()> {
    let daemon = TestDaemon::new()?;
    std::fs::remove_file(
        daemon
            .home
            .path()
            .join("packages/standalone/current/bin/codex"),
    )?;

    let output = daemon
        .command()
        .args(["app-server", "daemon", "update"])
        .output()?;
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("public daemon updates would replace Codex 1337")
    );
    assert!(daemon.pid("app-server.pid").is_err());
    assert!(daemon.pid("app-server-updater.pid").is_err());
    Ok(())
}
