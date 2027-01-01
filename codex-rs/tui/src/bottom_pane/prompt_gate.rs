//! A request may replace another inside the same view. Presentation belongs
//! to the current request, not to the lifetime of the pane or the thread.

use std::time::Instant;

use ratatui::text::Line;

use super::BottomPane;
use crate::style::StatusTone;
use crate::style::status_style;

#[derive(Clone, Copy)]
pub(crate) enum FileWait {
    Here,
    Related,
}

impl FileWait {
    pub(super) fn line(self) -> Line<'static> {
        let text = match self {
            Self::Here => "Waiting for file access · /access",
            Self::Related => "File request · /access",
        };
        Line::from(text).style(status_style(StatusTone::Attention))
    }
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PromptGate {
    #[default]
    Unseen,
    Painted,
    Open,
}

impl BottomPane {
    pub(crate) fn file_prompt_ready(&self) -> bool {
        if let Some(delay) = self.prompt_delay_remaining(Instant::now()) {
            self.frame_requester.schedule_maintenance_in(delay);
            return false;
        }
        true
    }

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
