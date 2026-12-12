//! A request may replace another inside the same view. Presentation belongs
//! to the current request, not to the lifetime of the pane or the thread.

use super::BottomPane;

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PromptGate {
    #[default]
    Unseen,
    Painted,
    Open,
}

impl BottomPane {
    pub(crate) fn protected_prompt(&mut self) -> Option<&mut PromptGate> {
        let view = self.active_view()?;
        // Only the frontmost decision owns the keyboard. Pending questions
        // behind a picker must not eat the picker's typeahead.
        if !view.terminal_title_requires_action() || view.is_complete() {
            return None;
        }
        if view.queued_prompt_needs_draw() {
            self.prompt_gate = PromptGate::Unseen;
        }
        Some(&mut self.prompt_gate)
    }
}
