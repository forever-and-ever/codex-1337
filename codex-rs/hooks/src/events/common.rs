use std::path::Path;

use codex_protocol::protocol::HookCompletedEvent;
use codex_protocol::protocol::HookOutputEntry;
use codex_protocol::protocol::HookOutputEntryKind;
use codex_protocol::protocol::HookRunStatus;
use codex_protocol::protocol::HookRunSummary;
use codex_utils_path_uri::PathUri;

use crate::engine::ConfiguredHandler;
use crate::engine::HandlerSourcePath;
use crate::engine::dispatcher;
use crate::output_spill::AdditionalContext;
use codex_protocol::models::ContentItemMetadata;

/// Identifies a thread-spawned subagent when a normal hook runs inside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentHookContext {
    pub agent_id: String,
    pub agent_type: String,
}

pub(crate) fn command_input_cwd(cwd: &Path, tool_cwd: Option<&PathUri>) -> String {
    tool_cwd.map_or_else(
        || cwd.display().to_string(),
        PathUri::inferred_native_path_string,
    )
}

pub(crate) fn join_text_chunks(chunks: Vec<String>) -> Option<String> {
    if chunks.is_empty() {
        None
    } else {
        Some(chunks.join("\n\n"))
    }
}

pub(crate) fn trimmed_non_empty(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

pub(crate) fn append_additional_context(
    entries: &mut Vec<HookOutputEntry>,
    additional_contexts_for_model: &mut Vec<AdditionalContext>,
    handler: &ConfiguredHandler,
    additional_context: String,
    metadata: &ContentItemMetadata,
) {
    // TELOS(no-vacuous-injections): a blank context says nothing to the model or the user.
    if additional_context.trim().is_empty() {
        return;
    }
    entries.push(HookOutputEntry {
        kind: HookOutputEntryKind::Context,
        text: additional_context.clone(),
    });
    additional_contexts_for_model.push(AdditionalContext {
        context: crate::HookContext {
            payload: crate::HookContextPayload::Text(additional_context),
            metadata: metadata.clone(),
        },
        limit: handler.additional_context_limit,
    });
}

pub(crate) fn flatten_additional_contexts<'a>(
    additional_contexts: impl IntoIterator<Item = &'a [AdditionalContext]>,
) -> Vec<AdditionalContext> {
    additional_contexts.into_iter().flatten().cloned().collect()
}

/// Preserve failure diagnostics while applying the handler's opt-in blocking policy.
pub(crate) fn apply_failure_policy(
    handler: &ConfiguredHandler,
    status: &mut HookRunStatus,
    entries: &mut Vec<HookOutputEntry>,
) -> Option<String> {
    if *status != HookRunStatus::Failed {
        return None;
    }
    let reason = handler.failure_block_reason()?;
    *status = HookRunStatus::Blocked;
    entries.push(HookOutputEntry {
        kind: HookOutputEntryKind::Feedback,
        text: reason.clone(),
    });
    Some(reason)
}

pub(crate) fn failure_block_reason(hook_events: &[HookCompletedEvent]) -> Option<String> {
    hook_events
        .iter()
        .filter(|event| event.run.status == HookRunStatus::Blocked)
        .flat_map(|event| &event.run.entries)
        .find(|entry| entry.kind == HookOutputEntryKind::Feedback)
        .map(|entry| entry.text.clone())
}

pub(crate) fn serialization_failure_hook_events(
    handlers: Vec<ConfiguredHandler>,
    turn_id: Option<String>,
    error_message: String,
) -> Vec<HookCompletedEvent> {
    handlers
        .into_iter()
        .filter(|handler| {
            !matches!(
                handler.source_path,
                HandlerSourcePath::ExecutorScoped { .. }
            )
        })
        .map(|handler| {
            let mut run = dispatcher::running_summary(&handler);
            run.status = HookRunStatus::Failed;
            run.completed_at = Some(run.started_at);
            run.duration_ms = Some(0);
            run.entries = vec![HookOutputEntry {
                kind: HookOutputEntryKind::Error,
                text: error_message.clone(),
            }];
            apply_failure_policy(&handler, &mut run.status, &mut run.entries);
            HookCompletedEvent {
                turn_id: turn_id.clone(),
                run,
            }
        })
        .collect()
}

pub(crate) fn serialization_failure_hook_events_for_tool_use(
    handlers: Vec<ConfiguredHandler>,
    turn_id: Option<String>,
    error_message: String,
    tool_use_id: &str,
) -> Vec<HookCompletedEvent> {
    serialization_failure_hook_events(handlers, turn_id, error_message)
        .into_iter()
        .map(|event| hook_completed_for_tool_use(event, tool_use_id))
        .collect()
}

pub(crate) fn hook_completed_for_tool_use(
    mut event: HookCompletedEvent,
    tool_use_id: &str,
) -> HookCompletedEvent {
    event.run = hook_run_for_tool_use(event.run, tool_use_id);
    event
}

pub(crate) fn hook_run_for_tool_use(mut run: HookRunSummary, tool_use_id: &str) -> HookRunSummary {
    run.id = format!("{}:{tool_use_id}", run.id);
    run
}
