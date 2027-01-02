//! Run alone: opening a governed ledger is irreversible for this process.
//! Authentication uses only disposable helpers. Providers are synthetic.

#[path = "host_access/operator.rs"]
mod operator;
use codex_protocol::models::PermissionProfile;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::Op;
use codex_protocol::protocol::ThreadSettingsOverrides;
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
    fs::write(sample.path().join("other.service"), "NOT_SHARED")?;
    let mode = codex_config::land_access::instructions::Desktop::Host;
    let root = mode.directory(home.path());
    let skill = root.join("skills/workflow");
    fs::create_dir_all(&skill)?;
    fs::write(
        skill.join("SKILL.md"),
        "---\nname: workflow\ndescription: Published workflow\n---\nLAZY_BODY",
    )?;
    fs::write(root.join("AGENTS.md"), "COMMON_DOCTRINE")?;
    fs::write(root.join("environment.md"), "HOST_ORIENTATION")?;
    fs::write(home.path().join("AGENTS.override.md"), "NOT_SHARED")?;
    mode.install(home.path())?;
    codex_host_access::attach_with_instructions(
        home.path(),
        &uuid::Uuid::new_v4().to_string(),
        None,
        false,
        Some(&root),
    )?;
    for (marker, start, next) in [
        (
            "PRIVATE_A",
            PermissionProfile::read_only(),
            PermissionProfile::workspace_write(),
        ),
        (
            "PRIVATE_B",
            PermissionProfile::workspace_write(),
            PermissionProfile::Disabled,
        ),
    ] {
        fs::write(root.join("model-instructions.md"), "PUBLISHED_MODEL")?;
        fs::write(home.path().join("AGENTS.md"), marker)?;
        fs::write(&unit, "[Service]\nExecStart=/usr/bin/false\n")?;
        let mut builder = test_codex()
            .with_home(Arc::clone(&home))
            .with_config(move |config| {
                config.developer_instructions = Some(marker.into());
                config.base_instructions = Some(marker.into());
                config
                    .permissions
                    .set_permission_profile(start)
                    .expect("set initial profile");
                config.permissions.approval_policy =
                    codex_config::Constrained::allow_any(AskForApproval::OnRequest);
            });
        // Neither a saved preset nor a live reviewer change owns the file view.
        let call = |id, tool, args: serde_json::Value| {
            sse(vec![
                ev_response_created(id),
                ev_function_call(id, tool, &args.to_string()),
                ev_completed(id),
            ])
        };
        let probe = json!({"command": "set -e; test \"$(cat /instructions/AGENTS.md)\" = COMMON_DOCTRINE; test ! -w /instructions/AGENTS.md; test -f /instructions/skills/workflow/SKILL.md; python3 -c 'import os,pathlib; p,=pathlib.Path(\"/files\").rglob(\"example.service\"); print(os.access(p,os.W_OK))'"});
        let save = json!({"path":shown, "text":"updated"});
        let batch = mount_sse_sequence(&server, vec![
            sse(vec![ev_response_created("a"), ev_function_call("list", "list_access", "{}"), ev_completed("a")]),
            sse(vec![ev_response_created("b"), ev_assistant_message("reply", "ready"), ev_completed("b")]),
            sse(vec![ev_response_created("absent"), ev_function_call("unknown", "request_file_access", r#"{"paths":[{"reason":"Find logs"}]}"#), ev_completed("absent")]),
            sse(vec![ev_response_created("files"), ev_function_call("ask", "request_file_access", &json!({"paths":[{"path":unit,"read_only":true,"reason":"Diagnose service"},{"path":missing,"read_only":true,"reason":"Check alternate location"}]}).to_string()), ev_completed("files")]),
            sse(vec![ev_response_created("c"), ev_function_call("read", "read_file", &json!({"path":shown}).to_string()), ev_completed("c")]),
            call("original", "host_exec", probe.clone()),
            call("upgrade", "request_file_access", json!({"paths":[{"path":unit,"reason":"Edit service"}]})),
            call("approved", "list_access", json!({})),
            call("before", "host_exec", probe.clone()),
            call("save", "save_file", save.clone()),
            sse(vec![ev_response_created("extra"), ev_function_call("extra", "request_file_access", &json!({"paths":[{"path":"/example/missing.log","reason":"Read service logs"}]}).to_string()), ev_completed("extra")]),
            call("writable", "list_access", json!({})),
            call("after", "host_exec", probe.clone()),
            call("write", "save_file", save.clone()),
            call("empty-install", "apply_system_changes", json!({})),
            call("supplied-install", "apply_system_changes", json!({"changes":[]})),
            sse(vec![ev_response_created("d"), ev_assistant_message("summary", "The service exits unsuccessfully."), ev_completed("d")]),
            sse(vec![ev_response_created("e"), ev_completed("e")]),
            sse(vec![ev_response_created("refresh"), json!({"type":"response.output_item.done","item":{"type":"compaction","encrypted_content":"SERVICE_CHECKPOINT"}}), ev_completed("refresh")]),
            sse(vec![ev_response_created("fresh"), ev_assistant_message("next","Ready."), ev_completed("fresh")]),
        ]).await;
        let first = builder.build(&server).await?;
        fs::write(first.cwd.path().join("AGENTS.md"), marker)?;
        first.submit_text_turn("List access.").await?;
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
            let upgrade = family.review()?;
            upgrade.apply("")?;
            tokio::time::timeout(std::time::Duration::from_secs(20), notices.recv()).await??;
            assert_eq!(fs::read_to_string(&unit)?, "updated");
            first
                .codex
                .update_thread_settings(ThreadSettingsOverrides {
                    permission_profile: Some(next),
                    ..Default::default()
                })
                .await?;
            let paused = family.review()?;
            paused.decline("Only the unit.")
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
        fs::remove_file(root.join("model-instructions.md"))?;
        let resumed = builder.restart(&server, &first).await?;
        resumed.submit_text_turn("Summarize.").await?;
        resumed.codex.submit(Op::Compact).await?;
        wait_for_event(&resumed.codex, |ev| match ev {
            EventMsg::TurnComplete(turn) => {
                assert!(turn.error.is_none(), "compaction failed: {:?}", turn.error);
                true
            }
            _ => false,
        })
        .await;
        resumed.submit_text_turn("Continue.").await?;
        resumed.codex.shutdown_and_wait().await?;
        let requests = batch.requests();
        assert_eq!(requests.len(), 20);
        // The old window keeps an immutable prefix. The next one must
        // rebuild from the publication, not the old session metadata.
        assert!(requests[0].instructions_text().contains("PUBLISHED_MODEL"));
        assert!(!requests[18].body_contains_text("PUBLISHED_MODEL"));
        assert!(requests[19].body_contains_text("SERVICE_CHECKPOINT"));
        assert!(!requests[19].body_contains_text("PUBLISHED_MODEL"));
        assert!(requests[19].body_contains_text("COMMON_DOCTRINE"));
        let output = |id: &str| {
            batch
                .function_call_output_text(id)
                .with_context(|| format!("missing {id}"))
        };
        let result =
            |id: &str| -> Result<serde_json::Value> { Ok(serde_json::from_str(&output(id)?)?) };
        let granted = json!([{"path":shown,"tree":false,"write":true}]);
        assert!(output("empty-install")?.contains("No staged changes"));
        assert!(output("supplied-install")?.contains("takes no arguments"));
        assert_eq!(result("original")?["output"], "False\n");
        assert_eq!(result("upgrade")?["granted"], granted);
        assert_eq!(result("approved")?, granted);
        assert_eq!(result("before")?["output"], "True\n");
        assert_eq!(result("save")?["exit_code"], 0);
        assert_eq!(result("writable")?, granted);
        assert_eq!(result("after")?["output"], "True\n");
        assert_eq!(result("write")?["exit_code"], 0);
        assert_eq!(fs::read_to_string(&unit)?, "updated");
        assert!(
            requests[3]
                .function_call_output_text("unknown")
                .context("missing path diagnostic")?
                .contains("Ask in chat")
        );
        for (i, request) in requests.iter().enumerate() {
            let body = request.body_json();
            let encoded = body.to_string();
            if i == 0 {
                for published in [
                    "COMMON_DOCTRINE",
                    "HOST_ORIENTATION",
                    "PUBLISHED_MODEL",
                    "Published workflow",
                    "/instructions/skills",
                ] {
                    assert!(encoded.contains(published), "missing {published}");
                }
            }
            for secret in [
                marker,
                "LAZY_BODY",
                "NOT_SHARED",
                home.path().to_str().context("home")?,
                first.cwd.path().to_str().context("cwd")?,
                "other.service",
            ] {
                assert!(!encoded.contains(secret), "unexpected input {secret}");
            }
            if i == 18 {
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
            assert_eq!(
                item["properties"]["access"]["enum"],
                json!(["ls", "r", "rw", "create"])
            );
            assert_eq!(item["properties"]["admin"]["type"], "boolean");
            assert!(names.contains(&"apply_system_changes"));
            assert!(names.contains(&"host_exec"));
            assert!(!names.iter().any(|&n| matches!(
                n,
                "exec"
                    | "exec_command"
                    | "shell"
                    | "apply_patch"
                    | "view_image"
                    | "operator_exec"
                    | "operator_sudo"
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
        assert_eq!(
            result("extra")?,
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
