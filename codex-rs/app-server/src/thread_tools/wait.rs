//! A deadline stops sampling; it says nothing about any task. Keep the last
//! completed read of each target, even if the next round is interrupted.
use super::MAX_WAIT_TARGETS;
use super::MAX_WAIT_TIMEOUT_MS;
use super::WaitArguments;
use super::WaitTarget;
use super::error;
use super::parse;
use super::same_thread;
use crate::request_processors::ThreadCoordinationService;
use codex_app_server_protocol::SortDirection;
use codex_app_server_protocol::ThreadItem;
use codex_app_server_protocol::ThreadItemPayload;
use codex_app_server_protocol::ThreadItemsListParams;
use codex_app_server_protocol::ThreadStatus;
use codex_app_server_protocol::ThreadTurnsListParams;
use codex_app_server_protocol::Turn;
use codex_app_server_protocol::TurnItemsView;
use codex_app_server_protocol::TurnStatus;
use codex_protocol::ThreadId;
use serde_json::Value;
use serde_json::json;
use std::collections::HashSet;
use std::time::Duration;
use tokio::time::Instant;

pub(super) async fn run(
    service: &ThreadCoordinationService,
    caller: &str,
    arguments: Value,
) -> Result<Value, String> {
    let arguments: WaitArguments = parse(arguments)?;
    let timeout_ms = arguments.timeout_ms.unwrap_or(MAX_WAIT_TIMEOUT_MS);
    if arguments.targets.is_empty() || arguments.targets.len() > MAX_WAIT_TARGETS {
        return Err(format!(
            "targets must contain between 1 and {MAX_WAIT_TARGETS} tasks"
        ));
    }
    if timeout_ms > MAX_WAIT_TIMEOUT_MS {
        return Err(format!("timeoutMs must not exceed {MAX_WAIT_TIMEOUT_MS}"));
    }
    let mut unique_targets = HashSet::new();
    for target in &arguments.targets {
        if same_thread(&target.thread_id, caller) {
            return Err("wait_threads cannot wait on the calling task".to_string());
        }
        let canonical_id = ThreadId::from_string(&target.thread_id).map_or_else(
            |_| target.thread_id.clone(),
            |thread_id| thread_id.to_string(),
        );
        if !unique_targets.insert(canonical_id) {
            return Err("wait_threads received duplicate target tasks".to_string());
        }
    }
    Ok(Box::pin(watch(
        &arguments.targets,
        Duration::from_millis(timeout_ms),
        |target| observe(service, target),
    ))
    .await)
}

struct Poll {
    report: Value,
    wake: Option<Value>,
}

enum Reading {
    Unseen,
    Failed(String),
    Observed(Value),
}

async fn watch<'a, F: Future<Output = Result<Poll, String>>>(
    targets: &'a [WaitTarget],
    wait: Duration,
    mut read: impl FnMut(&'a WaitTarget) -> F,
) -> Value {
    let snapshot = wait.is_zero();
    let deadline = Instant::now()
        + if snapshot {
            Duration::from_secs(5)
        } else {
            wait
        };
    let mut latest = targets.iter().map(|_| Reading::Unseen).collect::<Vec<_>>();
    let wake = 'watch: loop {
        for (index, target) in targets.iter().enumerate() {
            let now = Instant::now();
            if now >= deadline {
                break 'watch None;
            }
            let remaining = u32::try_from(targets.len() - index)
                .unwrap_or_else(|_| unreachable!("at most eight wait targets"));
            let until = now + (deadline - now) / remaining;
            // Cancel the *whole* observation. A timed-out turns read is
            // not evidence of an idle thread with no turns.
            match tokio::time::timeout_at(until, read(target)).await {
                Ok(Ok(Poll { report, wake })) => {
                    latest[index] = Reading::Observed(report);
                    if wake.is_some() {
                        latest.truncate(index + 1);
                        break 'watch wake;
                    }
                }
                Ok(Err(message)) => latest[index] = Reading::Failed(message),
                Err(_) => {}
            }
        }
        if snapshot || !latest.iter().any(|r| matches!(r, Reading::Observed(_))) {
            break None;
        }
        tokio::time::sleep_until(deadline.min(Instant::now() + Duration::from_secs(1))).await;
    };

    let mut polls = Vec::new();
    let mut errors = Vec::new();
    for (target, reading) in targets.iter().zip(latest) {
        let message = match reading {
            Reading::Observed(poll) => {
                polls.push(poll);
                continue;
            }
            Reading::Failed(message) => message,
            Reading::Unseen => "Timed out while reading task status".to_owned(),
        };
        errors.push(json!({"threadId": target.thread_id, "message": message}));
    }
    let expired = !snapshot && Instant::now() >= deadline;
    let mut result =
        json!({"timedOut": wake.is_none() && (!polls.is_empty() || expired), "wake": wake});
    result["polls"] = Value::Array(polls);
    if !errors.is_empty() {
        result["errors"] = Value::Array(errors);
    }
    result
}

async fn observe(service: &ThreadCoordinationService, target: &WaitTarget) -> Result<Poll, String> {
    let thread = service.read(&target.thread_id).await.map_err(error)?;
    let page = service
        .turns(ThreadTurnsListParams {
            defer_images: false,
            thread_id: thread.id.clone(),
            cursor: None,
            limit: Some(1),
            sort_direction: Some(SortDirection::Desc),
            items_view: Some(TurnItemsView::Summary),
        })
        .await;
    let latest = match page {
        Ok(page) => page.data.into_iter().next(),
        // An idle thread needs a turn witness to distinguish completion
        // from an empty history. Other statuses stand on their own.
        Err(err) if thread.status == ThreadStatus::Idle => return Err(error(err)),
        Err(_) => None,
    };
    let turn = latest.as_ref();
    let items = if let Some(turn) = turn {
        service
            .items(ThreadItemsListParams {
                defer_images: false,
                defer_output: None,
                thread_id: thread.id.clone(),
                turn_id: Some(turn.id.clone()),
                cursor: None,
                limit: Some(20),
                sort_direction: Some(SortDirection::Desc),
            })
            .await
            .ok()
    } else {
        None
    };
    let latest_item = match &items {
        Some(page) => page.data.first().map(|entry| &entry.item),
        None => turn.and_then(|turn| turn.items.last()),
    };
    let cursor = json!({
        "updatedAt": thread.updated_at,
        "status": thread.status,
        "turnId": turn.map(|turn| &turn.id),
        "turnStatus": turn.map(|turn| &turn.status),
        "latestItemId": latest_item.map(ThreadItem::id),
    })
    .to_string();
    let changed = target.after_cursor.as_deref() != Some(cursor.as_str());
    let wake = match (&thread.status, turn) {
        (ThreadStatus::Idle, Some(turn)) if changed && turn.status != TurnStatus::InProgress => {
            Some(json!({"threadId": thread.id, "reason": "turnCompleted", "turnId": turn.id}))
        }
        (ThreadStatus::Idle, None) | (ThreadStatus::NotLoaded | ThreadStatus::SystemError, _) => {
            Some(json!({"threadId": thread.id, "reason": "inactiveStatus"}))
        }
        (ThreadStatus::Active { active_flags }, _) if !active_flags.is_empty() => {
            Some(json!({"threadId": thread.id, "reason": "actionableStatus"}))
        }
        (ThreadStatus::Idle, Some(_)) | (ThreadStatus::Active { .. }, _) => None,
    };
    let answer = turn.and_then(|turn| {
        turn.items
            .iter()
            .rev()
            .find_map(|item| match &item.payload {
                ThreadItemPayload::AgentMessage {
                    id, text, phase, ..
                } => Some((
                    id,
                    changed.then(
                        || json!({"id": id, "turnId": turn.id, "phase": phase, "text": text}),
                    ),
                )),
                _ => None,
            })
    });
    let marker = turn.and_then(|turn| match &items {
        Some(page) => page
            .data
            .iter()
            .find_map(|entry| tool_marker(turn, &entry.item)),
        None => turn
            .items
            .iter()
            .rev()
            .take(20)
            .find_map(|item| tool_marker(turn, item)),
    });
    let mut report = json!({
        "schemaVersion": 1,
        "thread": {"id": thread.id, "status": thread.status},
        "cursor": cursor,
        "revision": thread.updated_at,
        "changed": changed,
        "latestTurn": turn.map(|turn| json!({
            "id": turn.id, "status": turn.status,
            "error": turn.error.as_ref().map(|error| json!({"message": error.message})),
            "startedAt": turn.started_at, "completedAt": turn.completed_at, "durationMs": turn.duration_ms
        })),
        "latestAssistantMessageId": answer.as_ref().map(|(id, _)| id),
        "latestToolMarkerId": marker.as_ref().map(|marker| &marker["id"]),
    });
    report["latestAssistantMessage"] = answer
        .and_then(|(_, message)| message)
        .unwrap_or(Value::Null);
    report["latestToolMarker"] = marker.filter(|_| changed).unwrap_or(Value::Null);
    Ok(Poll { report, wake })
}

fn tool_marker(turn: &Turn, item: &ThreadItem) -> Option<Value> {
    match item.payload.native_item() {
        ThreadItemPayload::CodeModeOwned(_) => {
            unreachable!("ownership ingress rejects nesting")
        }
        ThreadItemPayload::CommandExecution { id, status, .. } => Some(json!({
            "id": id, "turnId": turn.id, "type": "commandExecution",
            "name": "commandExecution", "status": status
        })),
        ThreadItemPayload::FileChange { id, status, .. } => Some(json!({
            "id": id, "turnId": turn.id, "type": "fileChange",
            "name": "fileChange", "status": status
        })),
        ThreadItemPayload::ImageGeneration(item) => Some(json!({
            "id": item.id, "turnId": turn.id, "type": "imageGeneration",
            "name": "imageGeneration", "status": item.status
        })),
        ThreadItemPayload::McpToolCall {
            id, tool, status, ..
        } => Some(json!({
            "id": id, "turnId": turn.id, "type": "mcpToolCall",
            "name": tool, "status": status
        })),
        ThreadItemPayload::DynamicToolCall {
            id, tool, status, ..
        } => Some(json!({
            "id": id, "turnId": turn.id, "type": "dynamicToolCall",
            "name": tool, "status": status
        })),
        ThreadItemPayload::CollabAgentToolCall {
            id, tool, status, ..
        } => Some(json!({
            "id": id, "turnId": turn.id, "type": "collabAgentToolCall",
            "name": tool, "status": status
        })),
        ThreadItemPayload::Sleep(item) => Some(json!({
            "id": item.id, "turnId": turn.id, "type": "sleep",
            "name": "sleep", "status": null
        })),
        ThreadItemPayload::WebSearch(item) => Some(json!({
            "id": item.id, "turnId": turn.id, "type": "webSearch",
            "name": "webSearch", "status": null
        })),
        ThreadItemPayload::UserMessage { .. }
        | ThreadItemPayload::FunctionCallOutput { .. }
        | ThreadItemPayload::ToolOutputTokens { .. }
        | ThreadItemPayload::CodeMode(_)
        | ThreadItemPayload::HookPrompt { .. }
        | ThreadItemPayload::AgentMessage { .. }
        | ThreadItemPayload::Plan { .. }
        | ThreadItemPayload::Reasoning { .. }
        | ThreadItemPayload::Thought { .. }
        | ThreadItemPayload::Preamble { .. }
        | ThreadItemPayload::StepAdmission(_)
        | ThreadItemPayload::ToolInput(_)
        | ThreadItemPayload::Arrival(_)
        | ThreadItemPayload::SubAgentActivity { .. }
        | ThreadItemPayload::ImageView { .. }
        | ThreadItemPayload::EnteredReviewMode { .. }
        | ThreadItemPayload::ExitedReviewMode { .. }
        | ThreadItemPayload::ContextCompaction { .. } => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[tokio::test(start_paused = true)]
    async fn expiry_preserves_observations_but_not_over_reported_errors() {
        let targets = ["busy", "gone"].map(|id| WaitTarget {
            thread_id: id.to_owned(),
            after_cursor: None,
        });
        // First round finishes. In the second the first read runs out of
        // time, the second fails, and the deadline falls during sleep.
        let mut reads = 0;
        let result = watch(&targets, Duration::from_secs(2), |target| {
            reads += 1;
            let n = reads;
            async move {
                match n {
                    1 | 2 => Ok(Poll {
                        report: json!(target.thread_id),
                        wake: None,
                    }),
                    3 => std::future::pending().await,
                    4 => Err("removed".into()),
                    _ => panic!("no new reads at the deadline"),
                }
            }
        })
        .await;
        assert_eq!(
            result,
            json!({
                "timedOut": true, "wake": null, "polls": ["busy"],
                "errors": [{"threadId": "gone", "message": "removed"}],
            })
        );
    }
}
