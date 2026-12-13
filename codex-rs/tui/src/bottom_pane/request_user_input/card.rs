use super::ChatComposer;
use super::RequestId;
use super::RequestUserInputOverlay;

impl RequestUserInputOverlay {
    pub(in crate::bottom_pane) fn set_card_focus(&mut self, focused: bool) {
        self.card_focused = focused;
        if focused {
            self.snooze_auto_resolution();
        } else {
            self.composer.flush_pending_input();
            self.composer.end_mouse_drag();
        }
    }

    pub(in crate::bottom_pane) fn card_is_blocking(&self) -> bool {
        self.request.is_blocking
    }

    pub(in crate::bottom_pane) fn card_preview(
        &self,
        width: u16,
    ) -> Vec<crate::terminal_hyperlinks::HyperlinkLine> {
        self.current_question()
            .map(|question| {
                crate::markdown::render_markdown_for_viewport(&question.question, width)
            })
            .unwrap_or_default()
    }

    pub(in crate::bottom_pane) fn card_progress(&self) -> Option<String> {
        self.auto_resolution_countdown_text_at(std::time::Instant::now())
            .or_else(|| {
                (self.question_count() > 0)
                    .then(|| format!("{} of {}", self.current_index() + 1, self.question_count()))
            })
    }

    fn card_editor_can_select(&self) -> bool {
        self.focus_is_notes()
            && !self.confirm_unanswered_active()
            && !self
                .current_question()
                .is_some_and(|question| question.is_secret)
    }

    pub(in crate::bottom_pane) fn card_composer(&self) -> Option<&ChatComposer> {
        self.card_editor_can_select().then_some(&self.composer)
    }

    pub(in crate::bottom_pane) fn card_composer_mut(&mut self) -> Option<&mut ChatComposer> {
        self.card_editor_can_select().then_some(&mut self.composer)
    }

    pub(in crate::bottom_pane) fn draft_id(&self) -> (RequestId, usize) {
        (self.request.request_id.clone(), self.current_index())
    }
}
