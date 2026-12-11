//! Stateless projection from canonical paginated rollout records to thread-history changes.
//!
//! This module is only for the new paginated rollout format that persists canonical
//! `ItemCompleted(TurnItem)` records, not legacy event-only rollouts.

use codex_protocol::protocol::EventMsg;
use codex_rollout::RolloutItem;
use codex_rollout::RolloutLine;

use crate::protocol::thread_history::ThreadHistoryChangeSet;
use crate::protocol::thread_history::ThreadHistoryItemChange;
use crate::protocol::thread_history::ThreadHistoryTurnMetadata;
use crate::protocol::v2::ThreadItem;
use crate::protocol::v2::ThreadItemPayload;
use crate::protocol::v2::TurnError;
use crate::protocol::v2::TurnStatus;

/// Project one durable rollout line without reconstructing earlier history.
///
/// Callers that replay a JSONL suffix should invoke it once per line, in ordinal order, so storage
/// can preserve the first and latest timestamps for repeated item snapshots independently.
pub fn project_rollout_line(line: &RolloutLine) -> ThreadHistoryChangeSet {
    if let RolloutItem::EventMsg {
        event: EventMsg::CodeModeOwned(owned),
        ..
    } = &line.item
    {
        let mut native = line.clone();
        native.item = RolloutItem::EventMsg(owned.payload().as_ref().clone());
        let mut changes = project_rollout_line(&native);
        for change in &mut changes.changed_items {
            change.item.payload = ThreadItemPayload::CodeModeOwned(crate::CodeModeOwned::new(
                owned.owner.clone(),
                Box::new(change.item.payload.clone()),
            ));
        }
        return changes;
    }
    match &line.item {
        RolloutItem::EventMsg {
            event: EventMsg::TurnStarted(event),
            ..
        } => ThreadHistoryChangeSet {
            changed_turns: vec![ThreadHistoryTurnMetadata {
                turn_id: event.turn_id.clone(),
                root_turn_id: event.root_turn_id.clone(),
                client_turn_id: event.client_turn_id.clone(),
                status: TurnStatus::InProgress,
                error: None,
                started_at: event.started_at,
                completed_at: None,
                duration_ms: None,
            }],
            ..Default::default()
        },
        RolloutItem::EventMsg {
            event: EventMsg::TurnComplete(event),
            ..
        } => ThreadHistoryChangeSet {
            changed_turns: vec![ThreadHistoryTurnMetadata {
                turn_id: event.turn_id.clone(),
                root_turn_id: event.root_turn_id.clone(),
                client_turn_id: event.client_turn_id.clone(),
                status: if event.error.is_some() {
                    TurnStatus::Failed
                } else {
                    TurnStatus::Completed
                },
                error: event.error.clone().map(TurnError::from),
                started_at: event.started_at,
                completed_at: event.completed_at,
                duration_ms: event.duration_ms,
            }],
            ..Default::default()
        },
        RolloutItem::EventMsg {
            event: EventMsg::TurnAborted(event),
            ..
        } => {
            let Some(turn_id) = event.turn_id.as_ref() else {
                return ThreadHistoryChangeSet::default();
            };
            ThreadHistoryChangeSet {
                changed_turns: vec![ThreadHistoryTurnMetadata {
                    turn_id: turn_id.clone(),
                    root_turn_id: event.root_turn_id.clone(),
                    client_turn_id: event.client_turn_id.clone(),
                    status: TurnStatus::Interrupted,
                    error: event.error.clone().map(TurnError::from),
                    started_at: event.started_at,
                    completed_at: event.completed_at,
                    duration_ms: event.duration_ms,
                }],
                ..Default::default()
            }
        }
        RolloutItem::EventMsg {
            event: EventMsg::ItemCompleted(event),
            ..
        } => ThreadHistoryChangeSet {
            changed_items: vec![ThreadHistoryItemChange {
                turn_id: event.turn_id.clone(),
                item: ThreadItem::from(event),
            }],
            ..Default::default()
        },
        RolloutItem::EventMsg {
            event: EventMsg::RawResponseCompleted(event),
            ..
        } => ThreadHistoryChangeSet {
            changed_items: ThreadItem::from_response_completed(event)
                .into_iter()
                .map(|projection| ThreadHistoryItemChange {
                    turn_id: projection.turn_id,
                    item: projection.item,
                })
                .collect(),
            ..Default::default()
        },
        RolloutItem::DynamicToolsUpdated { .. }
        | RolloutItem::SessionMeta(_)
        | RolloutItem::ResponseItem(_)
        | RolloutItem::InterAgentCommunication(_)
        | RolloutItem::InterAgentCommunicationMetadata { .. }
        | RolloutItem::Compacted(_)
        | RolloutItem::TurnContext(_)
        | RolloutItem::TokenUsageRecord(_)
        | RolloutItem::WorldState(_)
        | RolloutItem::QueuedInputRejected(_)
        | RolloutItem::RealtimeItem(_)
        | RolloutItem::RetainedContext(_)
        | RolloutItem::SecurityRiskScore(_)
        | RolloutItem::EventMsg { .. } => ThreadHistoryChangeSet::default(),
    }
}

#[cfg(test)]
#[path = "thread_history_projection_tests.rs"]
mod tests;
