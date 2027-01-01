//! The land listener selects a process-wide execution domain. Use a separate
//! test process and a local Responses peer, as for the Host file view.
use anyhow::Context;
use anyhow::Result;
use codex_config::Constrained;
use codex_config::land_access::reviewed_profile;
use codex_protocol::config_types::ApprovalsReviewer;
use codex_protocol::protocol::AskForApproval;
use codex_protocol::protocol::EventMsg;
use core_test_support::mock_server;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_sse_sequence;
use core_test_support::responses::sse;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event;
use serde_json::json;
use tempfile::TempDir;
use wiremock::MockServer;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn land_files_do_not_need_review_but_command_escalation_still_does() -> Result<()> {
    codex_core::config::land_review::install_worker();
    let server = MockServer::start().await;
    let sibling = TempDir::new()?;
    let path = sibling.path().join("result");
    let scenario = async {
        let call = |id, args: serde_json::Value| {
            sse(vec![
                ev_response_created(id),
                ev_function_call(id, "exec_command", &args.to_string()),
                ev_completed(id),
            ])
        };
        let reply = |id, text: &str| {
            sse(vec![
                ev_response_created(id),
                ev_assistant_message(id, text),
                ev_completed(id),
            ])
        };
        let reason = "Leave the network sandbox for the test action";
        let deny = json!({
            "risk_level": "high",
            "user_authorization": "low",
            "outcome": "deny",
            "rationale": "Not authorized by the test.",
        })
        .to_string();
        let responses = mount_sse_sequence(
            &server,
            vec![
                call(
                    "local",
                    json!({"cmd": format!("printf local > '{}'", path.display())}),
                ),
                call(
                    "review",
                    json!({
                        "cmd": "pwd",
                        "sandbox_permissions": "require_escalated",
                        "justification": reason,
                    }),
                ),
                reply("guardian", &deny),
                call(
                    "destroy",
                    json!({"cmd": format!("rm -rf '{}'", path.display())}),
                ),
                reply("second-review", &deny),
                reply("answer", "done"),
            ],
        )
        .await;
        let test = test_codex()
            .with_config(|config| {
                config.approvals_reviewer = ApprovalsReviewer::AutoReview;
                config.requested_approvals_reviewer = Some(ApprovalsReviewer::AutoReview);
                config.permissions.approval_policy =
                    Constrained::allow_any(AskForApproval::OnRequest);
                config
                    .permissions
                    .set_permission_profile(reviewed_profile())
                    .expect("land profile");
            })
            .build_with_auto_env(&server)
            .await?;
        test.start_text_turn("Write the marker, then ask for review.")
            .await?;
        let event = wait_for_event(&test.codex, |event| {
            matches!(
                event,
                EventMsg::ExecApprovalRequest(_) | EventMsg::TurnComplete(_)
            )
        })
        .await;
        assert!(matches!(event, EventMsg::TurnComplete(_)), "{event:?}");
        assert_eq!(std::fs::read_to_string(&path)?, "local");
        let requests = responses.requests();
        assert_eq!(requests.len(), 6);
        assert!(requests[0].body_contains_text("The land sets file access"));
        assert!(!requests[0].body_contains_text("all commands are permitted"));
        assert_eq!(
            requests[2].body_json()["client_metadata"]["x-openai-subagent"],
            "guardian"
        );
        assert!(requests[2].body_contains_text(reason));
        assert_eq!(
            requests[4].body_json()["client_metadata"]["x-openai-subagent"],
            "guardian"
        );
        assert!(requests[4].body_contains_text("rm -rf"));
        assert!(
            responses
                .function_call_output_text("review")
                .context("missing denial")?
                .to_lowercase()
                .contains("not authorized")
        );
        Ok(())
    };
    Box::pin(mock_server::run(&[&server], scenario)).await
}
