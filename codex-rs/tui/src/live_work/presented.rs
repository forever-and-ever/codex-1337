//! Hit targets become interactive only when their frame finishes terminal output.
use super::Focus;
use super::LiveWorkView;
use super::Rect;
use crate::custom_terminal::output;
pub(super) type FrameHits = output::FrameRecords<Vec<(Rect, Focus)>>;

impl LiveWorkView {
    pub(crate) fn capture_painted_frame(&mut self) {
        if output::capturing() {
            self.painted_hits.record(self.hits.clone());
            self.selection.capture_painted_frame();
        }
    }

    pub(crate) fn promote_presented_frame(&mut self) {
        if !output::is_active() {
            return;
        }
        self.hits = self.painted_hits.presented().cloned().unwrap_or_default();
        self.selection.promote_presented_frame();
    }
}
