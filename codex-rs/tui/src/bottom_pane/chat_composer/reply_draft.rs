use super::ChatComposer;
use crate::bottom_pane::BottomPane;

impl BottomPane {
    pub(crate) fn append_reply_draft(&mut self, text: &str) -> bool {
        if !self.composer_input_enabled() || self.composer.query_active() {
            return false;
        }
        let appended = self.composer.append_reply_draft(text);
        if appended {
            self.request_redraw();
        }
        appended
    }
}

impl ChatComposer {
    fn append_reply_draft(&mut self, text: &str) -> bool {
        self.flush_pending_input();
        if self.is_bang_shell_command() {
            return false;
        }
        let mut suffix = String::new();
        if !self.draft.textarea.text().is_empty() {
            suffix.push_str("\n\n");
        }
        suffix.push_str(text);
        self.move_cursor_to_end();
        self.insert_str(&suffix);
        true
    }
}
