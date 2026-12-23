use serde::Deserialize;

use crate::function_tool::FunctionCallError;
use crate::tools::context::ToolInvocation;
use crate::tools::context::ToolOutput;
use crate::tools::context::ToolPayload;
use crate::tools::context::boxed_tool_output;
use crate::tools::registry::CoreToolRuntime;
use crate::tools::registry::PostToolUsePayload;
use crate::tools::registry::PreToolUsePayload;
use crate::tools::registry::ToolExecutor;
use codex_code_mode::RuntimeResponse;
use codex_extension_api::CodeModeCellTiming;
use codex_tools::ToolName;
use codex_tools::ToolSpec;

use super::ExecContext;
use super::WAIT_TOOL_NAME;
use super::handle_runtime_response;
use super::telemetry::CodeModeToolCallGuard;
use super::telemetry::trace_id;
use super::wait_spec::create_wait_tool;

pub struct CodeModeWaitHandler {
    spec: ToolSpec,
}

#[derive(Debug, Deserialize)]
struct ExecWaitArgs {
    cell_id: String,
    #[serde(default)]
    max_tokens: Option<usize>,
    #[serde(default)]
    terminate: bool,
}

fn parse_arguments<T>(arguments: &str) -> Result<T, FunctionCallError>
where
    T: for<'de> Deserialize<'de>,
{
    serde_json::from_str(arguments).map_err(|err| {
        FunctionCallError::RespondToModel(format!("failed to parse function arguments: {err}"))
    })
}

impl ToolExecutor<ToolInvocation> for CodeModeWaitHandler {
    fn tool_name(&self) -> ToolName {
        ToolName::plain(WAIT_TOOL_NAME)
    }

    fn spec(&self) -> ToolSpec {
        self.spec.clone()
    }

    fn handle(&self, invocation: ToolInvocation) -> codex_tools::ToolExecutorFuture<'_> {
        Box::pin(self.handle_call(invocation))
    }

    fn supports_parallel_tool_calls(&self) -> bool {
        true
    }
}

impl CodeModeWaitHandler {
    pub(crate) fn new(
        description_override: Option<&str>,
        parameters_override: Option<&str>,
        max_yield_time_ms: u64,
    ) -> Self {
        Self {
            spec: create_wait_tool(description_override, parameters_override, max_yield_time_ms),
        }
    }

    // Default to interrupted if this future is dropped; telemetry::CodeModeToolCallGuard::finish
    // overwrites this handler's captured span on explicit success or failure, including early errors.
    #[tracing::instrument(
        name = "code_mode.handler.wait",
        level = "info",
        skip_all,
        fields(
            conversation.id = %invocation.session.thread_id,
            turn_id = invocation.step_context.turn.sub_id.as_str(),
            call_id = trace_id(&invocation.call_id),
            cell.id = tracing::field::Empty,
            outcome = "interrupted",
        )
    )]
    async fn handle_call(
        &self,
        invocation: ToolInvocation,
    ) -> Result<Box<dyn crate::tools::context::ToolOutput>, FunctionCallError> {
        let handler_span = tracing::Span::current();
        let ToolInvocation {
            session,
            step_context,
            call_id,
            tool_name,
            payload,
            ..
        } = invocation;
        let turn = step_context.turn.clone();

        let mut telemetry = CodeModeToolCallGuard::new(
            &session,
            turn.sub_id.clone(),
            turn.turn_metadata_state.clone(),
            call_id.clone(),
            WAIT_TOOL_NAME,
            handler_span,
        );
        let result = match payload {
            ToolPayload::Function { arguments }
                if tool_name.is_default_namespace()
                    && tool_name.name.as_str() == WAIT_TOOL_NAME =>
            {
                let args: ExecWaitArgs = parse_arguments(&arguments).inspect_err(|_error| {
                    telemetry.finish(/*success*/ false);
                })?;
                let exec = ExecContext { session, turn };
                let started_at = std::time::Instant::now();
                telemetry.cell_id = Some(args.cell_id.clone());
                let cell_id = codex_code_mode::CellId::new(args.cell_id);
                let scope = exec
                    .session
                    .services
                    .code_mode_service
                    .transcript_scope(&cell_id);
                if let Some(scope) = &scope {
                    scope.capture_alias(call_id.to_string(), &exec.turn);
                    scope
                        .record(
                            &exec.turn,
                            codex_protocol::code_mode::CodeModeEvent::WaitStarted {
                                call_id: call_id.to_string(),
                                target: None,
                            },
                        )
                        .await;
                }
                let code_mode = &exec.session.services.code_mode_service;
                let yielded = code_mode.dispatch_broker.yielded_cell(&cell_id);
                let wait_response = if args.terminate {
                    code_mode
                        .terminate(codex_code_mode::TerminateRequest {
                            cell_id: cell_id.clone(),
                            max_output_tokens: args.max_tokens,
                        })
                        .await
                } else {
                    code_mode
                        .wait(
                            codex_code_mode::WaitRequest {
                                cell_id: cell_id.clone(),
                                yield_time_ms: exec.turn.config.code_mode.max_yield_time_ms.get(),
                                max_output_tokens: args.max_tokens,
                            },
                            step_context.interjection.news().clone(),
                        )
                        .await
                };
                if let Some(scope) = &scope {
                    scope
                        .record(
                            &exec.turn,
                            codex_protocol::code_mode::CodeModeEvent::WaitCompleted {
                                call_id: call_id.to_string(),
                                target: None,
                            },
                        )
                        .await;
                }
                let wait_response = wait_response.map_err(|error| {
                    telemetry.finish(/*success*/ false);
                    FunctionCallError::RespondToModel(error)
                })?;
                if let codex_code_mode::WaitOutcome::LiveCell(response) = &wait_response {
                    // Dispatch already records failed waits. Re-parsing {"cell_id": 5} during
                    // replay used to abort the whole trace, and even a valid string can name
                    // a closed cell. Only the host can confirm which cell this wait reached.
                    let runtime_cell_id = match response {
                        RuntimeResponse::Yielded { cell_id, .. }
                        | RuntimeResponse::Terminated { cell_id, .. }
                        | RuntimeResponse::Result { cell_id, .. } => cell_id,
                    };
                    let cell_trace = exec
                        .session
                        .services
                        .rollout_thread_trace
                        .code_cell_trace_context(
                            exec.turn.sub_id.as_str(),
                            runtime_cell_id.as_str(),
                        );
                    cell_trace.record_wait_target(&call_id);
                    tracing::Span::current().record("cell.id", trace_id(runtime_cell_id.as_str()));
                    telemetry.cell_id = Some(runtime_cell_id.to_string());
                    exec.session
                        .services
                        .executed_tool_calls
                        .register_cell(runtime_cell_id, &call_id);
                    if !matches!(response, RuntimeResponse::Yielded { .. }) {
                        if let Some(scope) = &scope {
                            scope.terminal_admitted().await;
                        }
                        telemetry.record_cell_timing(
                            runtime_cell_id,
                            CodeModeCellTiming::WaitFinished {
                                result_buffered_for: wait_response
                                    .result_buffered_for()
                                    .unwrap_or_default(),
                            },
                        );
                        cell_trace.record_ended(response);
                        code_mode.finish_cell_dispatch(runtime_cell_id);
                        exec.session
                            .services
                            .analytics_events_client
                            .track_code_mode_tool_call(
                                codex_analytics::CodeModeToolCallFact::CellClosed {
                                    thread_id: exec.session.thread_id.to_string(),
                                    turn_id: exec.turn.sub_id.clone(),
                                    cell_id: runtime_cell_id.to_string(),
                                },
                            );
                    }
                } else {
                    telemetry.record_cell_timing(&cell_id, CodeModeCellTiming::CellUnavailable);
                }
                if let Some(cell) = yielded
                    && !matches!(
                        &wait_response,
                        codex_code_mode::WaitOutcome::LiveCell(RuntimeResponse::Yielded { .. })
                    )
                {
                    cell.collected
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                }
                if let Some(code_mode_host_duration) = wait_response.code_mode_host_duration() {
                    telemetry.record_code_mode_host_duration(code_mode_host_duration);
                }
                exec.session.services.elicitations.wait_until_clear().await;
                let wall_time = wait_response
                    .code_mode_host_duration()
                    .unwrap_or_else(|| started_at.elapsed());
                Ok(boxed_tool_output(handle_runtime_response(
                    &step_context.settings.model_info,
                    wait_response.into(),
                    args.max_tokens,
                    &exec.session.services.code_mode_service,
                    scope.as_deref(),
                    wall_time,
                    exec.turn.config.code_mode.experimental_show_cell_overhead,
                )))
            }
            _ => Err(FunctionCallError::RespondToModel(format!(
                "{WAIT_TOOL_NAME} expects JSON arguments"
            ))),
        };
        telemetry.finish(
            result
                .as_ref()
                .is_ok_and(codex_tools::ToolOutput::success_for_logging),
        );
        result
    }
}

impl CoreToolRuntime for CodeModeWaitHandler {
    fn pre_tool_use_payload(&self, _invocation: &ToolInvocation) -> Option<PreToolUsePayload> {
        // Code-mode `wait` is runtime control for an existing code cell, not a
        // standalone user action. Tool calls made from code mode still flow
        // through normal dispatch, but hooks should not block or rewrite the
        // wait loop itself.
        None
    }

    fn post_tool_use_payload(
        &self,
        _invocation: &ToolInvocation,
        _result: &dyn ToolOutput,
    ) -> Option<PostToolUsePayload> {
        // The wait result feeds code-mode control flow, so do not let
        // PostToolUse replace it with model-facing hook feedback.
        None
    }
}
