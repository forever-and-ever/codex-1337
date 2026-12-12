use codex_protocol::ThreadId;
use color_eyre::Result;

use super::App;
use crate::app_server_session::AppServerSession;
use crate::backend_id::BackendId;
use crate::pager_overlay::Overlay;
use crate::plan_review::ReviewView;
use crate::tui::Tui;
use crate::tui::TuiEvent;

pub(crate) struct ReplyReview {
    pub(crate) view: ReviewView,
    backend: BackendId,
    thread: ThreadId,
}

impl App {
    pub(super) fn open_reply_review(
        &mut self,
        tui: &mut Tui,
        server: &AppServerSession,
        markdown: String,
    ) -> Result<()> {
        let Some(thread) = self.reply_draft_thread() else {
            return Ok(());
        };
        tui.enter_alt_screen()?;
        self.cancel_pending_key_chord();
        self.transcript_view.jump_to_latest();
        self.overlay = Some(Overlay::ReplyReview(Box::new(ReplyReview {
            view: ReviewView::for_reply(markdown),
            backend: server.backend_id(),
            thread,
        })));
        Ok(())
    }

    pub(crate) fn handle_reply_review(
        &mut self,
        tui: &mut Tui,
        server: &AppServerSession,
        event: TuiEvent,
    ) -> Result<()> {
        let thread = self.reply_draft_thread();
        let Some(overlay @ Overlay::ReplyReview(_)) = &mut self.overlay else {
            return Ok(());
        };
        overlay.handle_event(tui, event)?;
        if let Overlay::ReplyReview(review) = overlay {
            let owns_draft = thread == Some(review.thread) && server.backend_id() == review.backend;
            review
                .view
                .finish_reply_draft(|text| owns_draft && self.chat_widget.append_reply_draft(text));
        }
        if overlay.is_done() {
            tui.set_mouse_capture(crate::tui::MouseCapture::Inherit)?;
            self.close_transcript_overlay(tui);
        }
        Ok(())
    }

    /// A same-thread replay replaces server views, not an unsent local edit.
    pub(super) fn clear_overlay_for_replay(&mut self) {
        if !matches!(&self.overlay, Some(Overlay::ReplyReview(review))
            if self.current_displayed_thread_id() == Some(review.thread))
        {
            self.overlay = None;
        }
    }

    fn reply_draft_thread(&self) -> Option<ThreadId> {
        self.current_displayed_thread_id()
            .filter(|id| self.chat_widget.thread_id() == Some(*id))
    }
}
