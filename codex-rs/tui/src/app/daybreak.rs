//! Resolve per-turn Daybreak access and persist the user's selection.

mod continuations;

use super::*;
use codex_protocol::turn_input::CyberAccessProgram;

impl App {
    pub(super) fn daybreak_program_for_turn(
        &self,
        thread_id: ThreadId,
        model: &str,
    ) -> Result<Option<CyberAccessProgram>, String> {
        let side_chat = self.chat_widget.side_conversation_active()
            || self.side_threads.contains_key(&thread_id);
        self.chat_widget
            .daybreak_program_for_model(model, side_chat)
    }

    pub(super) async fn persist_daybreak_selection(
        &mut self,
        server: &mut AppServerSession,
        thread_id: ThreadId,
        enabled: bool,
    ) {
        if self.active_thread_id != Some(thread_id) {
            return;
        }
        if enabled
            && (!self
                .chat_widget
                .config_ref()
                .features
                .enabled(Feature::CliDaybreak)
                || !self.chat_widget.daybreak_account_eligible()
                || !crate::daybreak::available(self.chat_widget.model_catalog().models()))
        {
            self.chat_widget.add_error_message(
                "Daybreak availability could not be confirmed for this account.".into(),
            );
            return;
        }
        self.persist_daybreak_selection_continuation(server, thread_id, enabled, |_| {});
    }
}
