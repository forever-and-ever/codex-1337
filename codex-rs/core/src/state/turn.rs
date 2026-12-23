//! Turn-scoped state, input waiters, and active turn metadata.

use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use tokio::sync::Mutex;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use tokio_util::task::AbortOnDropHandle;
use tokio_util::task::task_tracker::TaskTrackerToken;

use codex_diagnostics::GaugeGuard;
use codex_protocol::ResponseItemId;
use codex_protocol::dynamic_tools::DynamicToolCallResult;
use codex_rmcp_client::ElicitationResponse;
use rmcp::model::RequestId;
use tokio::sync::oneshot;

use super::TurnTokenUsage;
use crate::agent::types::AgentExecutionGuard;
use crate::session::SamplingInterrupt;
use crate::session::TurnInputQueue;
use crate::session::command_approval::CommandApproval;
use crate::session::prompts::Prompts;
use crate::session::step_context::StepContext;
use crate::session::turn_context::TurnContext;
use crate::tasks::AnySessionTask;
use codex_protocol::protocol::ReviewDecision;
use codex_protocol::protocol::TokenUsage;

/// Metadata about the currently running turn.
pub(crate) struct ActiveTurn {
    /// The slot's owner, retained after its task detaches to emit the terminal event.
    pub(crate) turn_id: Option<String>,
    /// Set only after execution admission succeeds; retained through finishing.
    pub(crate) admitted: bool,
    /// This turn was reserved to wake on agent mail already recorded in history.
    pub(crate) from_recorded_mail: bool,
    pub(crate) task: Option<RunningTask>,
    pub(crate) sampling_interrupt: Option<SamplingInterrupt>,
    /// Present when input admission is closed; cancelled when the final batch is recorded.
    /// Reservations that have not started still accept inputs.
    pub(crate) finishing: Option<CancellationToken>,
    /// Hosted mail can leave the queue before its ID is visible in history.
    pub(crate) injected_mail_ids: HashSet<ResponseItemId>,
    pub(crate) prompts: Prompts,
    pub(crate) turn_state: Arc<Mutex<TurnState>>,
    pub(crate) runtime_hold: Arc<crate::runtime_holds::RuntimeHold>,
    /// The host's permit for an admitted start, held until this turn ends.
    pub(crate) admission: Option<Box<dyn Send + Sync>>,
}

/// Whether mailbox deliveries should still be folded into the current turn.
///
/// State machine:
/// - A turn starts in `CurrentTurn`, so queued child mail can join the next
///   model request for that turn.
/// - After a terminal answer is recorded, even an empty one, we switch to
///   `NextTurn` to leave late child mail queued instead of extending the answer.
/// - If the same task later gets explicit same-turn work again (a steered user
///   prompt or a tool call after an untagged preamble), we reopen `CurrentTurn`
///   so that pending child mail is drained into that follow-up request.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum MailboxDeliveryPhase {
    /// Incoming mailbox messages can still be consumed by the current turn.
    #[default]
    CurrentTurn,
    /// The current turn already emitted a terminal answer; mailbox
    /// messages should remain queued for a later turn.
    NextTurn,
}

#[cfg(test)]
impl Default for ActiveTurn {
    fn default() -> Self {
        Self {
            turn_id: None,
            admitted: false,
            from_recorded_mail: false,
            task: None,
            sampling_interrupt: None,
            finishing: None,
            injected_mail_ids: HashSet::new(),
            prompts: Prompts::default(),
            turn_state: Arc::new(Mutex::new(TurnState::default())),
            runtime_hold: Arc::new(
                crate::runtime_holds::RuntimeHolds::default()
                    .acquire()
                    .expect("new test runtime"),
            ),
            admission: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TaskKind {
    Regular,
    Review,
    Compact,
}

pub(crate) struct RunningTask {
    pub(crate) span_link: Option<codex_otel::SpanLink>,
    pub(crate) done: Arc<Notify>,
    pub(crate) kind: TaskKind,
    pub(crate) task: Arc<dyn AnySessionTask>,
    pub(crate) cancellation_token: CancellationToken,
    /// MCP reviews can span sampling attempts and must stop even while the sampler drains.
    pub(crate) mcp_elicitation_cancellation: CancellationToken,
    pub(crate) handle: AbortOnDropHandle<()>,
    pub(crate) turn_context: Arc<TurnContext>,
    pub(crate) _agent_execution_guard: Option<AgentExecutionGuard>,
    // Drops after the execution permit on abort. The finalizer holds it until the turn clears.
    pub(crate) slot_released: Option<tokio_util::sync::DropGuard>,
    /// Follows the task into whichever finalizer claims its terminal event.
    pub(crate) outcome_handoff: Option<TaskTrackerToken>,
    pub(crate) _diagnostics_guard: GaugeGuard,
    // Timer recorded when the task drops to capture the full turn duration.
    pub(crate) _timer: Option<codex_otel::Timer>,
}

/// Mutable state for a single turn.
#[derive(Default)]
pub(crate) struct TurnState {
    pending_elicitations: HashMap<(String, RequestId), oneshot::Sender<ElicitationResponse>>,
    pending_dynamic_tools: HashMap<String, oneshot::Sender<DynamicToolCallResult>>,
    pub(crate) pending_input: TurnInputQueue,
    mailbox_delivery_phase: MailboxDeliveryPhase,
    pub(crate) tool_calls: u64,
    pub(crate) has_memory_citation: bool,
    pub(crate) token_usage_at_turn_start: TokenUsage,
    pub(crate) token_usage_by_model: TurnTokenUsage,
    /// The last step captured for execution or selected from a speculative fallback.
    /// Remains absent until a step is captured; standalone local compaction has no step.
    pub(crate) last_known_step_context: Option<Arc<StepContext>>,
}

pub(crate) struct PendingApproval {
    pub(crate) command: CommandApproval,
    pub(crate) sender: oneshot::Sender<(ReviewDecision, CommandApproval)>,
    pub(crate) kind: codex_protocol::approvals::ExecApprovalKind,
    // A yielded cell can emit a prompt for its original turn while a later turn services it.
    pub(crate) turn_id: String,
}

impl PendingApproval {
    pub(crate) fn reply(self, decision: ReviewDecision) {
        let _ = self.sender.send((decision, self.command));
    }

    pub(crate) fn validate(&self, decision: ReviewDecision) -> ReviewDecision {
        if self.kind == codex_protocol::approvals::ExecApprovalKind::HumanCommand
            && !matches!(
                decision,
                ReviewDecision::Approved | ReviewDecision::Denied { .. } | ReviewDecision::Abort
            )
        {
            ReviewDecision::denied("Managed command policy requires a one-time human approval.")
        } else {
            decision
        }
    }
}

impl TurnState {
    pub(crate) fn clear_pending_waiters(&mut self) {
        self.pending_elicitations.clear();
        self.pending_dynamic_tools.clear();
    }

    pub(crate) fn insert_pending_elicitation(
        &mut self,
        server_name: String,
        request_id: RequestId,
        tx: oneshot::Sender<ElicitationResponse>,
    ) -> Option<oneshot::Sender<ElicitationResponse>> {
        self.pending_elicitations
            .insert((server_name, request_id), tx)
    }

    pub(crate) fn remove_pending_elicitation(
        &mut self,
        server_name: &str,
        request_id: &RequestId,
    ) -> Option<oneshot::Sender<ElicitationResponse>> {
        self.pending_elicitations
            .remove(&(server_name.to_string(), request_id.clone()))
    }

    pub(crate) fn insert_pending_dynamic_tool(
        &mut self,
        key: String,
        tx: oneshot::Sender<DynamicToolCallResult>,
    ) -> Option<oneshot::Sender<DynamicToolCallResult>> {
        self.pending_dynamic_tools.insert(key, tx)
    }

    pub(crate) fn remove_pending_dynamic_tool(
        &mut self,
        key: &str,
    ) -> Option<oneshot::Sender<DynamicToolCallResult>> {
        self.pending_dynamic_tools.remove(key)
    }

    pub(crate) fn accept_mailbox_delivery_for_current_turn(&mut self) {
        self.set_mailbox_delivery_phase(MailboxDeliveryPhase::CurrentTurn);
    }

    pub(crate) fn accepts_mailbox_delivery_for_current_turn(&self) -> bool {
        self.mailbox_delivery_phase == MailboxDeliveryPhase::CurrentTurn
    }

    pub(crate) fn set_mailbox_delivery_phase(&mut self, phase: MailboxDeliveryPhase) {
        self.mailbox_delivery_phase = phase;
    }
}
