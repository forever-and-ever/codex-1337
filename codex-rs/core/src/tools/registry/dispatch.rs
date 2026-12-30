//! The registry lends the call exclusively during preparation. Once the hooks
//! and review pass, the handler and the immutable call can only run together.

use std::sync::Arc;
use std::time::Instant;

use codex_rollout::state_db;

use super::AnyToolResult;
use super::CoreToolRuntime;
use super::NativeReview;
use super::PreToolUseError;
use super::RegisteredTool;
use super::ToolRegistry;
use super::apply_pre_tool_use;
use crate::function_tool::FunctionCallError;
use crate::function_tool::OrCancelToolExt;
use crate::hook_runtime::PreToolUseContextPolicy;
use crate::tools::context::ToolCallState;
use crate::tools::context::ToolInvocation;
use crate::tools::review_native_tool_call;

#[path = "authority.rs"]
mod authority;

pub(super) struct Dispatch<'r, 'i> {
    grant: authority::Grant<'r, RegisteredTool>,
    invocation: &'i mut ToolInvocation,
}

impl<'r, 'i> Dispatch<'r, 'i> {
    pub(super) async fn select(
        registry: &'r ToolRegistry,
        invocation: &'i mut ToolInvocation,
    ) -> Option<Self> {
        if registry.host_only != crate::host_files::active() {
            return None;
        }
        let entry = registry.tools.get_key_value(&invocation.tool_name)?;
        let grant = authority::issue(
            &registry.tool_policy,
            &invocation.session.tool_policy,
            &invocation.tool_name,
            entry,
        )?;
        if !crate::mcp_tool_exposure::gates::allows_invocation(invocation, grant.registration())
            .await
        {
            return None;
        }
        Some(Self { grant, invocation })
    }

    pub(super) fn inspect(&self) -> (&'r Arc<dyn CoreToolRuntime>, &ToolInvocation) {
        (&self.grant.registration().runtime, self.invocation)
    }

    pub(super) async fn prepare(self) -> Result<Ready<'r, 'i>, PreToolUseError> {
        let Self { grant, invocation } = self;
        let registered = grant.registration();
        let tool = registered.runtime.as_ref();
        invocation.environments = match tool.live_environment_resolver() {
            Some(resolve) => resolve(invocation).await,
            None => tool.environments_for_input(invocation),
        }
        .map_err(PreToolUseError::Failed)?;
        apply_pre_tool_use(tool, invocation, PreToolUseContextPolicy::Publish).await?;

        if let Some(assessment) = &invocation.step_context.serving_assessment {
            let mut assessment = assessment.as_ref().clone();
            match crate::guardian::tool_permission_context(invocation) {
                Ok(permissions) => assessment.authorization.permissions = permissions,
                Err(_) => assessment.requires_review = true,
            }
            Arc::make_mut(&mut invocation.step_context).serving_assessment =
                Some(Arc::new(assessment));
        }

        if registered.native_review == NativeReview::Required {
            review_native_tool_call(invocation)
                .await
                .map_err(PreToolUseError::Failed)?;
        }
        let (registered_tool, invocation) = grant
            .redeem(&invocation.tool_name, invocation)
            .ok_or_else(|| {
                PreToolUseError::Failed(FunctionCallError::Fatal(
                    "tool identity changed during dispatch".into(),
                ))
            })?;
        Ok(Ready {
            registered_tool,
            invocation,
        })
    }
}

pub(super) struct Ready<'r, 'i> {
    registered_tool: &'r RegisteredTool,
    invocation: &'i ToolInvocation,
}

impl<'i> Ready<'_, 'i> {
    pub(super) fn invocation(&self) -> &'i ToolInvocation {
        self.invocation
    }

    pub(super) async fn handle(
        self,
        call_state: Option<&ToolCallState>,
    ) -> Result<AnyToolResult, FunctionCallError> {
        let Self {
            registered_tool,
            invocation,
        } = self;
        let call_id = invocation.call_id.clone();
        let payload = invocation.payload.clone();
        if let Some(state) = call_state {
            let _ = state.handler_started_at.set(Instant::now());
        }
        let tool = registered_tool.runtime.as_ref();
        let output = tool.handle(invocation.clone()).await?;
        let post_tool_use_payload =
            CoreToolRuntime::post_tool_use_payload(tool, invocation, output.as_ref());
        let result = AnyToolResult {
            call_id,
            payload,
            result: output,
            post_tool_use_payload,
        };
        crate::tools::user_messaging::capture_delivery(
            registered_tool,
            invocation,
            &result,
            call_state,
        );
        if result.result.contains_external_context()
            && invocation
                .step_context
                .turn
                .config
                .memories
                .disable_on_external_context
        {
            state_db::mark_thread_memory_mode_polluted(
                invocation.session.services.state_db.as_deref(),
                invocation.session.thread_id,
                "tool_output",
            )
            .or_cancel_tool(&invocation.cancellation_token)
            .await?;
        }
        Ok(result)
    }
}
