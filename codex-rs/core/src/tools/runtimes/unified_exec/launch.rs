//! Reports terminal process-creation failures as command attempts without a process handle.
//! Approval rejections retain their own lifecycle, and sandbox denials remain retryable.
//! Session shutdown drains failure publications that outlive the caller.

use crate::session::command_approval::CommandApproval;
use crate::tools::events::ToolEmitter;
use crate::tools::events::ToolEventCtx;
use crate::tools::events::ToolEventFailure;
use crate::tools::events::ToolEventStage;
use crate::tools::handlers::unified_exec::preparation::PreparedExecCommand;
use crate::tools::sandboxing::ToolCtx;
use crate::tools::sandboxing::ToolError;
use crate::unified_exec::UnifiedExecProcess;
use codex_protocol::protocol::ExecCommandSource;
use std::sync::Arc;

pub(super) async fn with_launch_failure_events(
    result: Result<Arc<UnifiedExecProcess>, ToolError>,
    req: &PreparedExecCommand,
    ctx: &ToolCtx,
    command_approval: &mut CommandApproval,
) -> Result<Arc<UnifiedExecProcess>, ToolError> {
    let Err(ToolError::Rejected(message)) = &result else {
        return result;
    };
    let plugin_attribution = if req.turn_environment.environment().is_remote() {
        let file_system = req
            .turn_environment
            .environment()
            .get_filesystem_without_reconnect();
        ctx.step_context
            .turn
            .plugin_attribution_for_executor_command(&req.command, &req.cwd, file_system.as_ref())
            .await
    } else {
        req.cwd.to_abs_path().ok().and_then(|cwd| {
            ctx.step_context
                .turn
                .plugin_attribution_for_command(&req.command, &cwd)
        })
    };
    let emitter = ToolEmitter::unified_exec(
        &req.command,
        req.cwd.clone(),
        ExecCommandSource::UnifiedExecStartup,
        /*process_id*/ None,
        plugin_attribution,
    );
    // Process custody owns this launch through both publications, even if the caller leaves.
    let (proposal_started_at_ms, _publication) = command_approval.handoff().unzip();
    let model_context = ctx.step_context.model_context();
    let mut event_ctx = ToolEventCtx::new(
        ctx.session.as_ref(),
        ctx.step_context.turn.as_ref(),
        &ctx.step_context.settings.model_info,
        &ctx.call_id,
        /*turn_diff_tracker*/ None,
    );
    event_ctx.proposal_started_at_ms = proposal_started_at_ms;
    event_ctx.model_context = Some(&model_context);
    emitter.emit(event_ctx, ToolEventStage::Begin).await;
    emitter
        .emit(
            event_ctx,
            ToolEventStage::Failure(ToolEventFailure::Message(message.clone())),
        )
        .await;
    result
}
