//! Usage warnings appear above the fullscreen composer when no interaction takes priority.

use super::*;
use ratatui::text::Line;

impl App {
    pub(super) fn composer_hint(&self, width: u16) -> Option<Line<'static>> {
        if !self.chat_widget.no_modal_or_popup_active()
            || !self.transcript_view.is_following()
            || self.transcript_view.has_active_interaction()
            || self.backtrack.primed
            || self.backtrack.overlay_preview_active
        {
            return None;
        }
        let width = width.checked_sub(/*rhs*/ 2)?;
        if width == 0 {
            return None;
        }
        self.chat_widget.usage_notice(width)
    }
}

#[cfg(test)]
#[path = "composer_hints_tests.rs"]
mod tests;
