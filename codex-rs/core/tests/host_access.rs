//! Run alone: opening a governed ledger is irreversible for this process.
//! No operator authentication or real provider needed.
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::Op;
use core_test_support::test_codex::StartThreadOptions;
use core_test_support::wait_for_event;
use std::fs;
use std::sync::Arc;

use anyhow::Context;
use anyhow::Result;
use codex_protocol::protocol::AskForApproval;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_sse_sequence;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use core_test_support::test_codex::test_codex;
use serde_json::json;
use tempfile::TempDir;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn governed_host_wire_and_replay() -> Result<()> {
    let server = start_mock_server().await;
    let home = Arc::new(TempDir::new()?);
    let sample = TempDir::new()?;
    let unit = sample.path().join("example.service");
    let missing = sample.path().join("alternate.service");
    let shown = format!("/files{}", unit.display());
    fs::write(&unit, "[Service]\nExecStart=/usr/bin/false\n")?;
    fs::write(sample.path().join("other.service"), "NOT_SHARED")?;
    codex_host_access::attach(home.path(), &uuid::Uuid::new_v4().to_string(), None, false)?;
    for marker in ["PRIVATE_A", "PRIVATE_B"] {
        fs::write(home.path().join("AGENTS.md"), marker)?;
        let mut builder = test_codex()
            .with_home(Arc::clone(&home))
            .with_config(move |config| {
                config.developer_instructions = Some(marker.into());
                config.base_instructions = Some(marker.into());
                config.permissions.approval_policy =
                    codex_config::Constrained::allow_any(AskForApproval::OnRequest);
            });
        let batch = mount_sse_sequence(&server, vec![
            sse(vec![ev_response_created("a"), ev_function_call("list", "list_access", "{}"), ev_completed("a")]),
            sse(vec![ev_response_created("b"), ev_assistant_message("reply", "ready"), ev_completed("b")]),
            sse(vec![ev_response_created("absent"), ev_function_call("unknown", "request_file_access", r#"{"paths":[{"reason":"Find logs"}]}"#), ev_completed("absent")]),
            sse(vec![ev_response_created("files"), ev_function_call("ask", "request_file_access", &json!({"paths":[{"path":unit,"read_only":true,"reason":"Diagnose service"},{"path":missing,"read_only":true,"reason":"Check alternate location"}]}).to_string()), ev_completed("files")]),
            sse(vec![ev_response_created("c"), ev_function_call("read", "read_file", &json!({"path":shown}).to_string()), ev_completed("c")]),
            sse(vec![ev_response_created("extra"), ev_function_call("extra", "request_file_access", &json!({"paths":[{"path":"/example/missing.log","reason":"Read service logs"}]}).to_string()), ev_completed("extra")]),
            sse(vec![ev_response_created("d"), ev_assistant_message("summary", "The service exits unsuccessfully."), ev_completed("d")]),
            sse(vec![ev_response_created("e"), ev_completed("e")]),
            sse(vec![ev_response_created("refresh"), ev_assistant_message("digest","Summary of approved service."), ev_completed("refresh")]),
        ]).await;
        let first = builder.build(&server).await?;
        fs::write(first.cwd.path().join("AGENTS.md"), marker)?;
        first.submit_turn("List access.").await?;
        let family = codex_host_access::family(&first.session_configured.thread_id.to_string())?;
        assert!(family.review()?.rows().is_empty());
        let mut notices = codex_host_access::subscribe();
        let approve = async {
            tokio::time::timeout(std::time::Duration::from_secs(20), notices.recv()).await??;
            let grants = family.review()?;
            assert_eq!(grants.rows().len(), 2);
            assert_eq!(grants.rows()[0].path(), unit);
            grants.apply("Read first.")?;
            tokio::time::timeout(std::time::Duration::from_secs(20), notices.recv()).await??;
            family.review()?.decline("Only the unit.")
        };
        tokio::try_join!(approve, first.submit_text_turn("Diagnose the service."))?;
        first.codex.ensure_rollout_materialized().await;
        first.codex.flush_rollout().await?;
        let fork = Box::pin(
            first.thread_manager.fork_legacy_thread(
                usize::MAX,
                StartThreadOptions::new(first.config.clone()),
                first
                    .session_configured
                    .rollout_path
                    .clone()
                    .context("source")?,
            ),
        )
        .await?;
        let child = codex_host_access::family(&fork.thread_id.to_string())?;
        assert_eq!(child.review()?.family(), family.review()?.family());
        assert_eq!(child.handles()?, family.handles()?);
        fork.thread.shutdown_and_wait().await?;
        let resumed = builder.restart(&server, &first).await?;
        resumed.submit_text_turn("Summarize.").await?;
        resumed.codex.submit(Op::Compact).await?;
        wait_for_event(&resumed.codex, |ev| matches!(ev, EventMsg::TurnComplete(_))).await;
        resumed.codex.shutdown_and_wait().await?;
        let requests = batch.requests();
        assert_eq!(requests.len(), 9);
        assert!(
            requests[3]
                .function_call_output_text("unknown")
                .context("missing path diagnostic")?
                .contains("Ask in chat")
        );
        for (i, request) in requests.iter().enumerate() {
            let body = request.body_json();
            let encoded = body.to_string();
            for secret in [
                marker,
                "NOT_SHARED",
                home.path().to_str().context("home")?,
                first.cwd.path().to_str().context("cwd")?,
                "other.service",
            ] {
                assert!(!encoded.contains(secret), "unexpected input {secret}");
            }
            if i == 8 {
                continue;
            }
            let tools = body["tools"].as_array().context("no tools")?;
            let names = tools
                .iter()
                .filter_map(|tool| tool["name"].as_str())
                .collect::<Vec<_>>();
            let spec = tools
                .iter()
                .find(|tool| tool["name"] == "request_file_access")
                .context("no file request")?;
            let item = &spec["parameters"]["properties"]["paths"]["items"];
            assert_eq!(item["required"], json!(["path", "reason"]));
            assert!(item["properties"].get("alias").is_none());
            assert!(names.contains(&"host_exec"));
            assert!(!names.iter().any(|&n| matches!(
                n,
                "exec" | "exec_command" | "shell" | "apply_patch" | "view_image"
            )));
        }
        assert!(
            requests[1]
                .function_call_output_text("list")
                .context("list response")?
                .contains("[]")
        );
        let reply = requests[4]
            .function_call_output_text("ask")
            .context("no reply")?;
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&reply)?,
            json!({
                "decision":"approved", "note":"Read first.",
                "errors":[{"path":missing,"error":"Not found."}],
                "granted":[{"path":shown,"tree":false,"write":false}]
            })
        );
        let denied = requests[6]
            .function_call_output_text("extra")
            .context("no denial")?;
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&denied)?,
            json!({
                "decision":"denied", "note":"Only the unit.", "granted":[]
            })
        );
        let diagnosis = requests[5]
            .function_call_output_text("read")
            .context("file response")?;
        assert!(
            diagnosis.contains("ExecStart=/usr/bin/false"),
            "{diagnosis}"
        );
    }
    Ok(())
}
