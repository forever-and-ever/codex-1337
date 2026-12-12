//! Retry an uncommitted motion, never a keystroke that might mark, copy, or close the view.

use super::Arc;
use super::CursorMotion;
use super::HistoryCell;
use super::SelectMode;
use super::TranscriptView;

impl TranscriptView {
    pub(super) fn request_select_motion(
        &mut self,
        cells: &[Arc<dyn HistoryCell>],
        motion: CursorMotion,
    ) {
        self.cancel_select_motion();
        let waiting = std::mem::take(&mut self.cache.waiting);
        self.move_select_cursor(cells, motion);
        self.cache.waiting |= waiting;
    }

    pub(super) fn stalled_select_motion(&mut self, mut mode: SelectMode, motion: CursorMotion) {
        // None at a real edge is final. Only a missing layout can make progress on redraw.
        mode.pending_motion = self.cache.waiting.then_some(motion);
        self.select_mode = Some(mode);
    }

    pub(super) fn cancel_select_motion(&mut self) {
        if let Some(mode) = &mut self.select_mode {
            mode.pending_motion = None;
        }
    }

    pub(in crate::transcript_view) fn select_motion_pending(&self) -> bool {
        self.select_mode
            .is_some_and(|mode| mode.pending_motion.is_some())
    }

    pub(in crate::transcript_view) fn resume_select_motion(
        &mut self,
        cells: &[Arc<dyn HistoryCell>],
    ) {
        if let Some(motion) = self.select_mode.and_then(|mode| mode.pending_motion) {
            self.request_select_motion(cells, motion);
        }
    }
}
