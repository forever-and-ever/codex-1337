//! Records accepted spawns, child turn attempts, and accepted stop commands.
//! Stable IDs in local trace events link the same child across workers.

use crate::SessionTelemetry;
use crate::events::shared::trace_event;
use codex_protocol::SessionId;
use codex_protocol::ThreadId;
use codex_protocol::protocol::AgentStatus;
use codex_protocol::protocol::CodexErrorInfo;
use codex_protocol::protocol::TurnAbortReason;
use strum_macros::IntoStaticStr;

/// A child turn attempt can be suspended and later started again on another worker.
#[derive(Clone, Copy, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum SubagentTurnStatus<'a> {
    Started,
    Completed,
    Failed(Option<&'a CodexErrorInfo>),
    Interrupted {
        reason: &'a TurnAbortReason,
        error: Option<&'a CodexErrorInfo>,
    },
    Suspended,
}

/// The operation accepted by the target's agent backend.
#[derive(Clone, Copy, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum SubagentStopAction {
    Close,
    Interrupt,
    Stop,
}

impl SessionTelemetry {
    /// Links a successful spawn to the child that will report turn attempts.
    pub fn record_multi_agent_spawned(
        &self,
        root_thread_id: SessionId,
        parent_turn_id: &str,
        child_thread_id: ThreadId,
    ) {
        trace_event!(
            self,
            event.name = "codex.multi_agent.spawned",
            root_thread_id = %root_thread_id,
            child_thread_id = %child_thread_id,
            parent_turn_id,
            product_sku = self.metadata.product_sku.unwrap_or("unknown"),
        );
    }

    /// Records a turn boundary using only the error class, never its message or payload.
    pub fn record_multi_agent_turn_lifecycle(
        &self,
        turn_id: &str,
        turn_kind: &'static str,
        status: SubagentTurnStatus<'_>,
    ) {
        let (error, abort_reason) = match status {
            SubagentTurnStatus::Failed(error) => (error, None),
            SubagentTurnStatus::Interrupted { reason, error } => {
                (error, Some(<&str>::from(reason)))
            }
            SubagentTurnStatus::Started
            | SubagentTurnStatus::Completed
            | SubagentTurnStatus::Suspended => (None, None),
        };
        let error_kind = error.map(<&str>::from);
        let status: &str = status.into();
        trace_event!(
            self,
            event.name = "codex.multi_agent.turn.lifecycle",
            child_thread_id = %self.metadata.conversation_id,
            turn_id,
            turn_kind,
            status,
            abort_reason,
            error_kind,
            product_sku = self.metadata.product_sku.unwrap_or("unknown"),
        );
    }

    /// Records an accepted stop even when the target was already idle or unloaded.
    pub fn record_multi_agent_stop_accepted(
        &self,
        root_thread_id: SessionId,
        child_thread_id: ThreadId,
        call_id: &str,
        action: SubagentStopAction,
        previous_status: Option<&AgentStatus>,
    ) {
        let caller_thread_id = self.metadata.conversation_id;
        let caller = if ThreadId::from(root_thread_id) == caller_thread_id {
            "root"
        } else {
            "subagent"
        };
        let action: &str = action.into();
        let previous_status = previous_status.map_or("unknown", <&str>::from);
        trace_event!(
            self,
            event.name = "codex.multi_agent.stop_accepted",
            root_thread_id = %root_thread_id,
            child_thread_id = %child_thread_id,
            caller_thread_id = %caller_thread_id,
            call_id,
            caller,
            action,
            previous_status,
            product_sku = self.metadata.product_sku.unwrap_or("unknown"),
        );
    }
}
