//! Admission and automatic-close share one phase, with no async phase-lock edge.
//!
//! Registrars retain `SessionState` from their open check through insertion. Close
//! takes that same lock only after nonblocking turn/admission/queue probes. Runtime
//! holds linearize against the final seal under the watch sender's mutation lock.

use super::prompts::Prompts;
use super::session::Session;
use crate::CodexThread;
use crate::runtime_holds::RuntimeActivity;
use crate::runtime_holds::RuntimeHolds;
use crate::state::ActiveTurn;
use crate::state::TurnState;
use codex_thread_store::ThreadStoreResult;
use std::collections::HashSet;
use std::sync::Arc;
use tokio::sync::Mutex;

pub(crate) enum IdleMailboxPolicy {
    Empty,
    RetainQueued,
    Rewind,
}

/// Only successful shutdown of this runtime's writer issues a receipt.
struct WriterReleased;

impl Session {
    pub(crate) async fn shutdown_persistence(&self) -> ThreadStoreResult<()> {
        if let Some(live_thread) = self.live_thread() {
            live_thread.shutdown().await?;
            self.services.thread_extension_data.insert(WriterReleased);
        }
        Ok(())
    }

    pub(crate) async fn begin_explicit_close(&self) {
        self.state.lock().await.runtime_holds.close();
    }

    pub(crate) fn reserve_runtime_turn(&self) -> Option<ActiveTurn> {
        Some(ActiveTurn {
            injected_mail_ids: HashSet::new(),
            from_recorded_mail: false,
            task: None,
            turn_id: None,
            admitted: false,
            sampling_interrupt: None,
            finishing: None,
            prompts: Prompts::default(),
            turn_state: Arc::new(Mutex::new(TurnState::default())),
            runtime_hold: Arc::new(self.runtime_holds.acquire()?),
            admission: None,
        })
    }

    /// Keeps an admitted start's host permit until its turn ends, so a host drain
    /// still counts the turn before observing its first event.
    pub(crate) async fn retain_turn_admission(
        &self,
        turn_id: &str,
        admission: Option<Box<dyn Send + Sync>>,
    ) {
        let Some(admission) = admission else {
            return;
        };
        if let Some(turn) = self.active_turn.lock().await.as_mut()
            && turn.turn_id.as_deref() == Some(turn_id)
        {
            turn.admission = Some(admission);
        }
    }

    pub(crate) fn seal_idle_runtime(
        &self,
        revision: u64,
        mailbox: &IdleMailboxPolicy,
    ) -> crate::runtime_holds::IdleSeal {
        use crate::runtime_holds::IdleSeal;
        let Ok(_admission) = self.mcp_extension_admission.try_acquire() else {
            return IdleSeal::Contended;
        };
        let Ok(_publication) = self.terminal_publication.try_lock() else {
            return IdleSeal::Contended;
        };
        let Ok(active) = self.active_turn.try_lock() else {
            return IdleSeal::Contended;
        };
        if active.is_some() || self.has_outstanding_durable_sleep() {
            return IdleSeal::Busy;
        }
        let mailbox_ready = match mailbox {
            IdleMailboxPolicy::Empty | IdleMailboxPolicy::Rewind => {
                self.input_queue.can_prove_mailbox_empty()
            }
            IdleMailboxPolicy::RetainQueued => self.input_queue.can_prove_mailbox_retainable(),
        };
        match mailbox_ready {
            None => return IdleSeal::Contended,
            Some(false) => return IdleSeal::Busy,
            Some(true) => {}
        }
        let Ok(_state) = self.state.try_lock() else {
            return IdleSeal::Contended;
        };
        let sealed = match mailbox {
            IdleMailboxPolicy::Empty | IdleMailboxPolicy::RetainQueued => {
                self.runtime_holds.seal(revision)
            }
            IdleMailboxPolicy::Rewind => self.runtime_holds.reserve_rewind(revision),
        };
        if sealed {
            IdleSeal::Sealed
        } else {
            IdleSeal::Busy
        }
    }

    pub(crate) fn wake_after_rewind_refusal(&self) {
        self.input_queue.pending_work_wake.notify_one();
    }
}

impl CodexThread {
    /// A shutdown snapshot should not reconstitute the warm cache. Inability
    /// to prove a pending queue empty conservatively keeps the runtime.
    pub fn needs_runtime_recovery(&self) -> bool {
        !matches!(
            self.session.runtime_holds.activity(),
            RuntimeActivity::Quiet { .. }
        ) || self.session.has_outstanding_durable_sleep()
            || self.session.input_queue.can_prove_mailbox_empty() != Some(true)
    }

    /// A connection can outlive the runtime that authorized its extension.
    /// Cancelling an individual lease must never stop the runtime.
    pub fn extension_lease_token(&self) -> tokio_util::sync::CancellationToken {
        self.session.shutting_down.child_token()
    }

    pub fn writer_released(&self) -> bool {
        self.thread_extension_data()
            .get::<WriterReleased>()
            .is_some()
    }

    /// The owner belongs to this runtime, never merely to its durable thread ID.
    pub fn runtime_holds(&self) -> RuntimeHolds {
        self.session.runtime_holds.clone()
    }

    /// Observes automatic teardown's residency exclusion without initiating it.
    /// Closing is never made admissible by waiting; callers must re-resolve identity.
    pub async fn wait_for_idle_close(&self) {
        let _gate = self.residency_gate.read().await;
    }
}
