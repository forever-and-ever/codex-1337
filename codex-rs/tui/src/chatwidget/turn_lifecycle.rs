//! Agent-turn lifecycle state for `ChatWidget`.

use std::collections::HashMap;

use codex_utils_sleep_inhibitor::SleepInhibitor;

#[derive(Debug)]
pub(super) struct TurnLifecycleState {
    pub(super) sleep_inhibitor: SleepInhibitor,
    /// Tracks whether codex-core currently considers an agent turn to be in progress.
    pub(super) agent_turn_running: bool,
    /// Pin the running turn's behavior even if the next turn's settings change.
    pub(super) persistent_turn: bool,
    pub(super) sleep_item_id: Option<String>,
    pub(super) running_from_history: bool,
    pub(super) elapsed_at_idle: Option<(String, std::time::Duration)>,
    pub(super) last_turn_id: Option<String>,
    /// A live or restored turn makes the parent available for side-chat creation.
    pub(super) has_turn_history: bool,
    /// Server confirmed admission to a turn whose live start we have yet to process.
    pub(super) admitted_turn_id: Option<String>,
    /// False records an untimed turn boundary that may still receive a completion label.
    pub(super) rendered_completion_turn_ids: HashMap<String, bool>,
}

impl TurnLifecycleState {
    pub(super) fn new(prevent_idle_sleep: bool) -> Self {
        Self {
            sleep_inhibitor: SleepInhibitor::new(prevent_idle_sleep),
            agent_turn_running: false,
            persistent_turn: false,
            sleep_item_id: None,
            running_from_history: false,
            elapsed_at_idle: None,
            last_turn_id: None,
            has_turn_history: false,
            admitted_turn_id: None,
            rendered_completion_turn_ids: HashMap::new(),
        }
    }

    pub(super) fn start(&mut self) {
        self.agent_turn_running = true;
        self.sleep_item_id = None;
        self.running_from_history = false;
        self.sleep_inhibitor.set_turn_running(/*turn_running*/ true);
    }

    pub(super) fn finish(&mut self) {
        self.agent_turn_running = false;
        self.persistent_turn = false;
        self.sleep_item_id = None;
        self.running_from_history = false;
        self.sleep_inhibitor
            .set_turn_running(/*turn_running*/ false);
    }

    pub(super) fn is_persistent_turn(&self) -> bool {
        self.agent_turn_running && self.persistent_turn
    }

    pub(super) fn is_running_or_admitted(&self) -> bool {
        self.agent_turn_running || self.admitted_turn_id.is_some()
    }

    pub(super) fn restore_running(&mut self, running: bool) {
        self.agent_turn_running = running;
        self.sleep_inhibitor.set_turn_running(running);
    }

    pub(super) fn reset_thread(&mut self) {
        self.finish();
        self.last_turn_id = None;
        self.elapsed_at_idle = None;
        self.has_turn_history = false;
        self.admitted_turn_id = None;
        self.rendered_completion_turn_ids.clear();
    }

    pub(super) fn set_prevent_idle_sleep(&mut self, enabled: bool) {
        self.sleep_inhibitor = SleepInhibitor::new(enabled);
        self.sleep_inhibitor
            .set_turn_running(self.agent_turn_running);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_and_finish_update_running_state() {
        let mut state = TurnLifecycleState::new(/*prevent_idle_sleep*/ false);

        state.start();
        assert!(state.agent_turn_running);
        assert!(state.sleep_inhibitor.is_turn_running());

        state.finish();
        assert!(!state.agent_turn_running);
        assert!(!state.sleep_inhibitor.is_turn_running());
    }
}
