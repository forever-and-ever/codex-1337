//! Reserves the exact pending turn and acquires host capacity without blocking dispatch.

use crate::agent::host::AgentTurnAdmission;
use crate::agent::host::AgentTurnAdmissionRequest;
use crate::session::TurnInput;
use crate::session::session::Session;
use crate::session::turn_context::TurnContext;
use crate::state::ActiveTurn;
use crate::state::TurnState;
use codex_async_utils::OrCancelExt;
use codex_protocol::error::CodexErr;
use codex_protocol::error::CodexErrorDetails;
use codex_protocol::error::Result;

use crate::session::turn_recording::Recording;
use crate::session::turn_recording::run_hooks_and_record_input_entries;

use codex_protocol::protocol::TurnAbortReason;
use codex_thread_store::PersistContext;
use std::sync::Arc;
use tokio::sync::Mutex;
use tokio::sync::MutexGuard;
use tokio_util::sync::CancellationToken;

// TELOS(server-hosted-agents): pending-work reservations cannot recreate replaced turns.
pub(crate) enum TaskAdmission {
    Unreserved(Vec<TurnInput>),
    Reserved {
        input: Vec<TurnInput>,
        turn_state: Arc<Mutex<TurnState>>,
    },
}

impl From<Vec<TurnInput>> for TaskAdmission {
    fn from(input: Vec<TurnInput>) -> Self {
        Self::Unreserved(input)
    }
}

impl TaskAdmission {
    pub(super) fn matches(&self, turn: &ActiveTurn) -> bool {
        match self {
            Self::Unreserved(_) => true,
            Self::Reserved { turn_state, .. } => Arc::ptr_eq(&turn.turn_state, turn_state),
        }
    }

    pub(super) async fn lock<'a>(
        &self,
        session: &'a Session,
    ) -> Option<MutexGuard<'a, Option<ActiveTurn>>> {
        let mut active = session.active_turn.lock().await;
        if session.runtime_holds.is_closing() {
            return None;
        }
        match self {
            Self::Unreserved(_) => {
                if active.is_none() {
                    *active = Some(session.reserve_runtime_turn()?);
                }
            }
            Self::Reserved { .. } => {
                if active
                    .as_ref()
                    .is_none_or(|turn| !self.matches(turn) || turn.task.is_some())
                {
                    return None;
                }
            }
        }
        Some(active)
    }

    pub(super) fn into_input(self) -> Vec<TurnInput> {
        match self {
            Self::Unreserved(input) | Self::Reserved { input, .. } => input,
        }
    }
}

pub(super) async fn admit(
    session: &Arc<Session>,
    context: &Arc<TurnContext>,
    provider: &dyn AgentTurnAdmission,
    cancellation: &CancellationToken,
) -> Result<Vec<TurnInput>> {
    let guard = provider
        .admit_turn(AgentTurnAdmissionRequest {
            thread_id: session.thread_id,
            turn_id: context.sub_id.clone(),
        })
        .or_cancel(cancellation)
        .await
        .map_err(|_| CodexErr::new(CodexErrorDetails::TurnAborted))??;

    // Acquiring this lock waits for turn registration to finish before attaching the permit.
    // A cancelled/replaced task must never install its permit into a newer task,
    // even if recovery reused the turn ID.
    let mut active = session.active_turn.lock().await;
    let turn = active
        .as_mut()
        .filter(|turn| turn.turn_id.as_deref() == Some(context.sub_id.as_str()))
        .ok_or_else(|| CodexErr::new(CodexErrorDetails::TurnAborted))?;
    let task = turn
        .task
        .as_mut()
        .filter(|task| task.turn_context.same_admission(context))
        .filter(|_| !cancellation.is_cancelled())
        .ok_or_else(|| CodexErr::new(CodexErrorDetails::TurnAborted))?;
    let input = context.take_initial_input().ok_or_else(|| {
        CodexErr::Fatal("initial input missing from the task awaiting host admission".into())
    })?;
    task._agent_execution_guard = Some(guard);
    turn.admitted = true;
    Ok(input)
}

impl Session {
    pub(crate) fn host_turn_admission(&self) -> Option<&dyn AgentTurnAdmission> {
        match &self.agent_runtime {
            crate::agent::host::AgentRuntimeServices::Controller => None,
            crate::agent::host::AgentRuntimeServices::Host(services) => {
                Some(services.turn_admission.as_ref())
            }
        }
    }

    /// Interruption and suspension stop the task before it can persist its initial input.
    pub(crate) async fn record_pending_initial_input(
        self: &Arc<Self>,
        context: &Arc<TurnContext>,
        turn: &ActiveTurn,
        abort_reason: Option<&TurnAbortReason>,
    ) -> Result<()> {
        let Some(input) = context.take_initial_input() else {
            return Ok(());
        };
        let mut pending_input = self
            .input_queue
            .take_pending_input_for_turn_state(&turn.turn_state)
            .await;
        let recording = if abort_reason == Some(&TurnAbortReason::Interrupted) {
            // The client retries unacknowledged steers, not the opening submission.
            pending_input.retain(|entry| !matches!(entry.input, TurnInput::UserInput { .. }));
            Recording::Interrupted {
                admitted: turn.admitted,
            }
        } else {
            Recording::Live(PersistContext::Standard)
        };
        run_hooks_and_record_input_entries(
            self,
            context,
            &context.capture_current_model_info(),
            Some(&input),
            &pending_input,
            recording,
        )
        .await?;
        Ok(())
    }
}
