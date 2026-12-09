//! A Plan question bank is one tool call, not every unanswered question in the chat.
use super::AsyncQuestions;
use super::BankAnswer;
use super::QuestionSubmission;
use codex_context_fragments::AnsweredQuestion;
use codex_context_fragments::ContextualUserFragment;
use codex_protocol::user_input::MAX_USER_INPUT_TEXT_CHARS;
use std::time::Duration;

impl AsyncQuestions {
    fn next_in_bank(&self) -> Option<usize> {
        let current = self.current_answer()?;
        self.state
            .pending
            .iter()
            .enumerate()
            .find_map(|(i, question)| {
                (i != self.state.current_idx
                    && question.message_id == current.message_id
                    && matches!(question.bank, BankAnswer::Pending))
                .then_some(i)
            })
    }

    pub(super) fn submit_label(&self) -> &'static str {
        if self.current_answer().is_none_or(|q| q.bank.individual()) {
            "submit"
        } else if self.next_in_bank().is_some() {
            "save & next"
        } else {
            "send answers"
        }
    }

    pub(super) fn skip_current_question(&mut self) {
        if self.current_answer().is_some_and(|q| q.bank.individual()) {
            self.remove_current_question();
        } else {
            self.finish_bank_step(None, false);
        }
    }

    pub(super) fn finish_bank_step(&mut self, answer: Option<String>, queued: bool) {
        if answer
            .as_ref()
            .is_some_and(|text| text.chars().count() > MAX_USER_INPUT_TEXT_CHARS)
        {
            self.composer.show_footer_flash(
                "Answer too long; shorten it before sending".into(),
                Duration::from_secs(5),
            );
            return;
        }
        if let Some(next) = self.next_in_bank() {
            if let Some(text) = answer {
                self.state.pending[self.state.current_idx].bank = BankAnswer::Held { text, queued };
                self.state.current_idx = next;
            } else {
                let removed = self.state.current_idx;
                self.remove_current_question();
                self.state.current_idx = next - usize::from(removed < next);
            }
            self.restore_current_draft();
            self.composer.reset_vim_mode();
            return;
        }
        let Some(current) = self.current_answer() else {
            return;
        };
        let mut queue_bank = queued;
        let mut entries = self
            .state
            .pending
            .iter()
            .enumerate()
            .filter(|(_, item)| item.message_id == current.message_id)
            .filter_map(|(index, item)| {
                let text = if index == self.state.current_idx {
                    answer.as_deref()?
                } else if let BankAnswer::Held { text, queued } = &item.bank {
                    queue_bank |= queued;
                    text.as_str()
                } else {
                    return None;
                };
                Some((
                    item.question_id.as_str(),
                    item.question.title.as_str(),
                    text,
                ))
            });
        let Some((id, title, text)) = entries.next() else {
            // All skipped: no invented user message.
            self.remove_current_question();
            return;
        };
        let mut reply = AnsweredQuestion::new(id, title, text);
        for (id, title, text) in entries {
            reply.push(id, title, text);
        }
        let text = reply.render().into_text().unwrap_or_default();
        if text.chars().count() > MAX_USER_INPUT_TEXT_CHARS {
            self.composer.show_footer_flash(
                "Answers too long; shorten or skip a response".into(),
                Duration::from_secs(5),
            );
            return;
        }
        // Delivery may refuse: retain all answers until ChatWidget acknowledges the submission.
        self.submission = Some(if queue_bank {
            QuestionSubmission::Queue(text)
        } else {
            QuestionSubmission::Submit(text)
        });
    }
}
