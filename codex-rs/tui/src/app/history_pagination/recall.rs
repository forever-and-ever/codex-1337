//! Only a focused composer key can ask for more history. Any subsequent input supersedes it.

use super::App;
use super::AppServerSession;
use super::HistoryContent;
use crate::tui::TuiEvent;
use crossterm::event::KeyEventKind;
use crossterm::event::MouseEventKind;
use std::collections::HashSet;

impl App {
    pub(in crate::app) fn arm_prompt_recall(
        &mut self,
        event: &TuiEvent,
        server: &AppServerSession,
    ) {
        let eligible = match event {
            TuiEvent::Key(key) if key.kind != KeyEventKind::Release => {
                self.chat_widget.thread_id().is_some_and(|id| {
                    self.overlay.is_none()
                        && self.scrollback_has_older_history
                        && server.has_older_items(id)
                })
            }
            TuiEvent::Paste(_) => false,
            TuiEvent::Mouse(mouse) if mouse.kind != MouseEventKind::Moved => false,
            _ => return,
        };
        self.chat_widget.arm_prompt_recall(eligible);
    }

    pub(in crate::app) fn request_prompt_page(&self, server: &mut AppServerSession) {
        if self.chat_widget.awaiting_prompt()
            && let Some(id) = self.chat_widget.thread_id()
        {
            self.request_older_history_page(server, id);
        }
    }

    pub(super) fn advance_prompt_recall(
        &mut self,
        server: &AppServerSession,
        page: &HistoryContent,
        hidden: &HashSet<(&str, &str)>,
    ) {
        if self
            .chat_widget
            .admit_earlier_prompts(page, hidden, self.overlay.is_none())
            && !self
                .chat_widget
                .thread_id()
                .is_some_and(|id| server.has_older_items(id))
        {
            self.chat_widget.arm_prompt_recall(false);
        }
    }
}
