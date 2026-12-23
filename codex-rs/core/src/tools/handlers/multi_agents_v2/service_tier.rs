use super::CoreToolRuntime;
use super::Deserialize;
use super::FunctionCallError;
use super::ToolExecutor;
use super::ToolInvocation;
use super::ToolName;
use super::ToolPayload;
use super::function_arguments;
use super::parse_arguments;
use super::resolve_agent_target;
use crate::tools::handlers::multi_agents_spec::create_set_agent_service_tier_tool;
use codex_tools::ToolSpec;

pub(crate) struct Handler;

impl ToolExecutor<ToolInvocation> for Handler {
    fn tool_name(&self) -> ToolName {
        ToolName::plain("set_agent_service_tier")
    }
    fn spec(&self) -> ToolSpec {
        create_set_agent_service_tier_tool()
    }
    fn handle(&self, invocation: ToolInvocation) -> codex_tools::ToolExecutorFuture<'_> {
        Box::pin(async move {
            let args: Args = parse_arguments(&function_arguments(invocation.payload)?)?;
            let target = resolve_agent_target(
                &invocation.session,
                &invocation.step_context.turn,
                &args.target,
            )
            .await?;
            let status = invocation
                .session
                .services
                .agent_control
                .select_agent_service_tier(invocation.session.thread_id, target, &args.service_tier)
                .await
                .map_err(|error| FunctionCallError::RespondToModel(error.to_string()))?;
            Ok(
                crate::tools::handlers::multi_agents_common::agent_tool_output(
                    "set_agent_service_tier",
                    status,
                ),
            )
        })
    }
}

impl CoreToolRuntime for Handler {
    fn matches_kind(&self, payload: &ToolPayload) -> bool {
        matches!(payload, ToolPayload::Function { .. })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    target: String,
    service_tier: String,
}
