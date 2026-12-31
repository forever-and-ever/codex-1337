use anyhow::Context;
use anyhow::Result;
use anyhow::ensure;
use core_test_support::PathBufExt;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::start_websocket_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::test_codex;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

const ORIGIN_URL: &str = "https://example.invalid/cxa5426/repo.git";

pub(super) fn run_git(cwd: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .with_context(|| format!("run git {}", args.join(" ")))?;
    ensure!(
        output.status.success(),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_string())
}

fn create_git_repo() -> Result<(TempDir, String)> {
    let repo = TempDir::new()?;
    run_git(repo.path(), &["init", "-q", "-b", "main"])?;
    run_git(repo.path(), &["config", "user.name", "CXA-5426"])?;
    run_git(
        repo.path(),
        &["config", "user.email", "cxa5426@example.invalid"],
    )?;
    std::fs::write(repo.path().join("README.md"), "initial\n")?;
    run_git(repo.path(), &["add", "README.md"])?;
    run_git(repo.path(), &["commit", "-qm", "initial"])?;
    run_git(repo.path(), &["remote", "add", "origin", ORIGIN_URL])?;
    let head = run_git(repo.path(), &["rev-parse", "HEAD"])?;
    Ok((repo, head))
}

fn turn_metadata(request: &Value) -> Result<Value> {
    serde_json::from_str(
        request["client_metadata"]["x-codex-turn-metadata"]
            .as_str()
            .context("turn metadata")?,
    )
    .context("valid turn metadata")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn websocket_turns_omit_repository_and_client_telemetry() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let (repo, head) = create_git_repo()?;
    std::fs::write(repo.path().join("untracked.txt"), "untracked sentinel")?;
    std::fs::write(repo.path().join("README.md"), "modified sentinel")?;
    let server = start_websocket_server(vec![vec![
        vec![ev_response_created("warm-1"), ev_completed("warm-1")],
        vec![
            ev_response_created("resp-1"),
            ev_assistant_message("msg-1", "done"),
            ev_completed("resp-1"),
        ],
    ]])
    .await;
    let cwd = repo.path().to_path_buf();
    let mut builder = test_codex()
        .with_model("test-gpt-5.1-codex")
        .with_config(move |config| {
            config.cwd = cwd.abs();
            config.analytics_enabled = Some(true);
        });
    let test = builder.build_with_prewarmed_websocket(&server).await?;
    test.submit_turn("hello").await?;

    let messages = server.single_connection();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].body_json()["generate"], json!(false));
    for message in messages {
        let body = message.body_json();
        let metadata = turn_metadata(&body)?;
        for key in ["workspaces", "installation_id", "turn_started_at_unix_ms"] {
            assert!(metadata.get(key).is_none(), "{key}");
        }
        let serialized = serde_json::to_string(&body)?;
        for value in [
            head.as_str(),
            "example.invalid/cxa5426",
            "untracked sentinel",
            "modified sentinel",
            "x-codex-installation-id",
        ] {
            assert!(!serialized.contains(value), "{value}");
        }
    }
    test.codex.shutdown_and_wait().await?;
    server.shutdown().await;
    Ok(())
}
