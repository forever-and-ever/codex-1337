use super::ChatWidget;

impl ChatWidget {
    pub(crate) fn append_reply_draft(&mut self, text: &str) -> bool {
        if self.is_read_only_view() {
            return false;
        }
        self.bottom_pane.append_reply_draft(text)
    }
}
