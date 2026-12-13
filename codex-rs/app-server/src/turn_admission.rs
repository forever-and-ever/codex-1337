//! Tracks client runtime changes and turn starts admitted before a shutdown drain,
//! and the admitted turns Core has not yet finished.

use codex_app_server_protocol::JSONRPCErrorError;
use codex_extension_api::TurnStartAdmission;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use tokio::sync::watch;

use crate::error_code::server_draining_error;

mod gate;
pub(crate) use gate::Admissions;
use gate::Gate;
use gate::Holder;

#[derive(Clone, Debug)]
pub(crate) struct TurnAdmission {
    state: Arc<Mutex<Gate>>,
    active_tx: watch::Sender<Admissions>,
}

impl Default for TurnAdmission {
    fn default() -> Self {
        Self {
            state: Arc::new(Mutex::new(Gate::default())),
            active_tx: watch::channel(Admissions::default()).0,
        }
    }
}

pub(crate) struct TurnPermit {
    admission: TurnAdmission,
    holder: Holder,
}

impl TurnAdmission {
    pub(crate) fn begin_drain(&self) {
        self.lock().closed = true;
    }

    /// Check quiescence and close admission atomically with respect to new work.
    #[cfg(unix)]
    pub(crate) fn begin_idle_drain(&self, running_turns: &watch::Receiver<usize>) -> bool {
        let mut state = self.lock();
        // Core holds an admitted start's permit until its turn ends, so a turn the
        // running count has yet to observe still holds admission. Read the running
        // count under this lock: an earlier snapshot can miss a request that acquires
        // and releases its permit before we close the gate.
        state.close_if_idle(*running_turns.borrow())
    }

    pub(crate) fn subscribe_active(&self) -> watch::Receiver<Admissions> {
        self.active_tx.subscribe()
    }

    pub(crate) fn ensure_open(&self) -> Result<(), JSONRPCErrorError> {
        if self.lock().closed {
            return Err(server_draining_error());
        }
        Ok(())
    }

    // Admit and close take the same short lock. The permit keeps shutdown from
    // finishing while an earlier request is still preparing or submitting work.
    pub(crate) fn admit(&self) -> Result<TurnPermit, JSONRPCErrorError> {
        self.acquire(Holder::Request)
    }

    fn acquire(&self, holder: Holder) -> Result<TurnPermit, JSONRPCErrorError> {
        let mut state = self.lock();
        if !state.acquire(holder) {
            return Err(server_draining_error());
        }
        self.active_tx.send_replace(state.active);
        Ok(TurnPermit {
            admission: self.clone(),
            holder,
        })
    }

    fn lock(&self) -> MutexGuard<'_, Gate> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl TurnStartAdmission for TurnAdmission {
    fn admit_turn_start(&self) -> Option<Box<dyn Send + Sync>> {
        self.acquire(Holder::Turn)
            .ok()
            .map(|permit| Box::new(permit) as Box<dyn Send + Sync>)
    }
}

impl Drop for TurnPermit {
    fn drop(&mut self) {
        let mut state = self.admission.lock();
        state.release(self.holder);
        self.admission.active_tx.send_replace(state.active);
    }
}

#[cfg(test)]
#[path = "turn_admission_tests.rs"]
mod tests;
