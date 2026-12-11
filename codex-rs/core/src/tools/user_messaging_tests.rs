use crate::tools::context::FunctionToolOutput;
use crate::tools::context::ToolCallState;
use crate::tools::context::ToolPayload;
use crate::tools::registry::AnyToolResult;
use crate::tools::registry::PostToolUsePayload;
use crate::tools::registry::ToolExposure;
use crate::tools::registry::tests::test_invocation;
use crate::tools::spec_plan::tests::mcp_runtime;
use crate::tools::user_messaging::capture_delivery;
use codex_guardian_context::ContextBudgeting;
use codex_tools::ToolName;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use std::sync::Arc;
use test_case::test_case;

#[test_case("slack__send_message", json!({"text": "Staging only?"}), true; "other_app")]
#[test_case("user_message_send_message_to_thread", json!({"text": "Staging only?"}), true; "other_user_message_action")]
#[test_case("user_messaging_send_message", json!({"text": "Staging only?"}), false; "failed_send")]
#[test_case("user_messaging_send_message", json!({"text": " "}), true; "empty_text")]
#[tokio::test]
async fn undelivered_or_unrelated_messages_have_no_evidence(
    name: &str,
    input: Value,
    success: bool,
) {
    let state = capture_messages(
        ToolName::namespaced("codex_apps", name),
        [input],
        success,
        ContextBudgeting::Fixed,
    )
    .await;
    assert_eq!(state.delivered_assistant_message.get(), None);
}

const LONG_MESSAGE_BYTES: usize = 4_000;

#[test_case(ContextBudgeting::Fixed, "codex_apps", "user_message_send_message"; "fixed_flat")]
#[test_case(ContextBudgeting::Elastic, "codex_apps", "user_messaging_send_message"; "elastic_flat")]
#[test_case(ContextBudgeting::Fixed, "codex_apps__user_message", "send_message"; "fixed_namespace")]
#[test_case(ContextBudgeting::Elastic, "codex_apps__user_messaging", "_send_message"; "elastic_namespace")]
#[tokio::test]
async fn capture_keeps_the_first_confirmed_rewritten_message(
    budgeting: ContextBudgeting,
    namespace: &str,
    name: &str,
) {
    let rewritten = "x".repeat(LONG_MESSAGE_BYTES);
    let state = capture_messages(
        ToolName::namespaced(namespace, name),
        [
            json!({"text": rewritten}),
            json!({"text": "Replace the question?"}),
        ],
        /*success*/ true,
        budgeting,
    )
    .await;
    let expected = match budgeting {
        ContextBudgeting::Fixed => {
            crate::guardian::guardian_truncate_text(
                &rewritten,
                crate::guardian::GUARDIAN_MAX_ROOT_MESSAGE_TOKENS,
            )
            .0
        }
        ContextBudgeting::Elastic => rewritten,
    };
    assert_eq!(state.delivered_assistant_message.get(), Some(&expected));
}

async fn capture_messages(
    name: ToolName,
    inputs: impl IntoIterator<Item = Value>,
    success: bool,
    budgeting: ContextBudgeting,
) -> ToolCallState {
    let (session, mut turn) = crate::session::tests::make_session_and_context().await;
    Arc::make_mut(&mut turn.config).guardian_sync_elastic_budget =
        (budgeting == ContextBudgeting::Elastic).then(Default::default);
    let tool = mcp_runtime(
        "codex_apps",
        name.namespace.as_deref().unwrap(),
        &name.name,
        ToolExposure::Direct,
    );
    let tool_name = tool.runtime.tool_name();
    let mut invocation = test_invocation(session.into(), turn.into(), "message-call", tool_name);
    let state = ToolCallState::default();
    for input in inputs {
        let result = addressed_result(name.clone(), input, success);
        invocation.payload = result.payload.clone();
        capture_delivery(&tool, &invocation, &result, Some(&state));
    }
    state
}

fn addressed_result(tool_name: ToolName, input: Value, success: bool) -> AnyToolResult {
    AnyToolResult {
        call_id: "message-call".into(),
        payload: ToolPayload::Function {
            arguments: r#"{"text":"Original question before hooks"}"#.to_owned(),
        },
        result: Box::new(FunctionToolOutput::from_text(
            "Message sent.".to_owned(),
            Some(success),
        )),
        post_tool_use_payload: Some(PostToolUsePayload {
            tool_cwd: None,
            tool_name,
            tool_use_id: "message-call".to_owned(),
            parent_tool_use_id: None,
            tool_input: input,
            tool_response: json!({}),
        }),
    }
}
