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
use gate::Lease;
pub(crate) use gate::ShutdownAction;
pub(crate) use gate::ShutdownSignal;
pub(crate) use gate::ShutdownState;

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
    lease: Option<Lease>,
}

impl TurnAdmission {
    #[cfg(test)]
    pub(crate) fn begin_drain(&self) {
        self.signal(&mut ShutdownState::Running, ShutdownSignal::Forceable);
    }

    pub(crate) fn signal(&self, state: &mut ShutdownState, signal: ShutdownSignal) {
        self.lock().signal(state, signal);
    }

    pub(crate) fn poll_shutdown(
        &self,
        state: &mut ShutdownState,
        running_turns: &mut watch::Receiver<usize>,
    ) -> (ShutdownAction, Admissions, usize) {
        let mut gate = self.lock();
        // A permit bridges the interval before Core publishes a new running turn.
        // Read the watch inside the same lock that linearizes admission and closure.
        let running = *running_turns.borrow_and_update();
        (gate.poll(state, running), gate.active, running)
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
        let lease = state.acquire(holder).ok_or_else(server_draining_error)?;
        self.active_tx.send_replace(state.active);
        Ok(TurnPermit {
            admission: self.clone(),
            lease: Some(lease),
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
        let Some(lease) = self.lease.take() else {
            return;
        };
        state.release(lease);
        self.admission.active_tx.send_replace(state.active);
    }
}

#[cfg(test)]
#[path = "turn_admission_tests.rs"]
mod tests;
