use super::ChatWidget;
use super::UserMessageSource;
use codex_protocol::ThreadId;
use codex_protocol::config_types::ModeKind;

impl ChatWidget {
    pub(crate) fn prepare_plan_feedback(
        &mut self,
        thread: ThreadId,
        text: &str,
    ) -> Result<super::AppCommand, String> {
        if self.thread_id != Some(thread) || self.blocks_direct_input {
            return Err(
                "This conversation cannot accept a review right now. Your notes are saved.".into(),
            );
        }
        if self.active_mode_kind() != ModeKind::Plan {
            return Err(
                "Switch to Plan mode before sending feedback. Your notes are saved.".into(),
            );
        }
        self.prepare_scoped_prompt(text, UserMessageSource::Prompt)
            .ok_or_else(|| {
                "Wait for outstanding input to finish before sending. Your notes are saved.".into()
            })
    }
}
