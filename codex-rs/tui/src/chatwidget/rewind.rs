//! Rewind's stand-in for the composer; `app/rewind.rs` owns the selection.

use super::ChatWidget;

impl ChatWidget {
    /// Replace the composer with the rewind view.
    pub(crate) fn show_rewind(&mut self) {
        self.bottom_pane.show_rewind();
    }

    pub(crate) fn set_rewind_status(&mut self, status: crate::bottom_pane::RewindStatus) {
        self.bottom_pane.set_rewind_status(status);
    }

    pub(crate) fn rewind_has_focus(&self) -> bool {
        self.bottom_pane.rewind_has_focus()
    }

    pub(crate) fn route_rewind_key(&mut self, key: crossterm::event::KeyEvent) {
        self.bottom_pane.route_rewind_key(key);
    }

    pub(crate) fn dismiss_rewind(&mut self) {
        self.bottom_pane.dismiss_rewind();
    }

    pub(crate) fn shows_rewind(&self) -> bool {
        self.bottom_pane.shows_rewind()
    }

    pub(crate) fn rewind_has_pending_input(&self) -> bool {
        self.pending_image_submission.is_some()
            || self.initial_user_message.is_some()
            || self.input_queue.has_unconfirmed_messages()
            || self.input_queue.has_queued_follow_up_messages()
    }

    /// Rewind waits for the same running task that upstream's Esc-Esc backtracking waited for.
    pub(crate) fn is_task_running(&self) -> bool {
        self.bottom_pane.is_task_running()
    }
}
