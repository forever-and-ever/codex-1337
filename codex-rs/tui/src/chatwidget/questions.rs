//! Connect the retained question editor to ordinary input delivery and queue navigation.
//! Only explicit question replies or skips consume pending questions; ordinary prompts preserve them.

use super::*;
use crate::bottom_pane::QuestionSubmission;
use codex_protocol::items::AsyncUserInputQuestion;

impl ThreadInputState {
    /// Apply live input receipts even when this thread has no mounted composer.
    pub(crate) fn observe_completion(&mut self, item: &ThreadItemPayload) {
        match item {
            ThreadItemPayload::AgentMessage {
                id,
                questions: Some(questions),
                ..
            } => {
                let mode = self
                    .active_collaboration_mask
                    .as_ref()
                    .and_then(|mask| mask.mode)
                    .unwrap_or(ModeKind::Default);
                self.questions
                    .get_or_insert_default()
                    .append_in_mode(id, questions, mode);
            }
            ThreadItemPayload::UserMessage {
                client_id, content, ..
            } => {
                if let Some(client_id) = client_id {
                    self.input_queue.discard_pending_steer(client_id);
                }
                if let Some(replies) = crate::async_question_reply::parse_input(content) {
                    let ids = replies
                        .into_iter()
                        .map(|reply| reply.question_item_id)
                        .collect::<Vec<_>>();
                    self.questions.get_or_insert_default().resolve_answers(&ids);
                }
            }
            _ => {}
        }
    }
}

impl ChatWidget {
    pub(crate) fn question_card_is_focused(&self) -> bool {
        self.bottom_pane
            .question_card()
            .is_some_and(|card| card.focused())
    }

    pub(crate) fn question_card_owns_escape(&self, key: KeyEvent) -> bool {
        self.question_card_is_focused()
            && key_hint::plain(KeyCode::Esc).is_press(key)
            && (self.bottom_pane.focused_sync_question().is_some()
                || self.local_settings.tui.question_esc_back)
    }

    pub(crate) fn question_card(&self) -> Option<crate::bottom_pane::QuestionCard<'_>> {
        self.bottom_pane
            .question_card()
            .map(|card| card.with_async_escape(self.local_settings.tui.question_esc_back))
    }

    pub(crate) fn set_question_card_focus(&mut self, focused: bool) -> bool {
        self.bottom_pane.set_question_card_focus(focused)
    }

    pub(super) fn add_async_questions(
        &mut self,
        message_id: &str,
        questions: &[AsyncUserInputQuestion],
    ) {
        let previous_count = self.bottom_pane.question_editor().unanswered_count();
        let mode = self.active_mode_kind();
        self.bottom_pane
            .push_async_questions(message_id, questions, mode);
        let added_count = self.bottom_pane.question_editor().unanswered_count() - previous_count;
        if added_count > 0 {
            let title = match questions {
                [question] if !question.title.trim().is_empty() => {
                    truncate_text(question.title.trim(), /*max_graphemes*/ 30)
                }
                _ if added_count == 1 => "Question requested".to_string(),
                _ => format!("{added_count} questions requested"),
            };
            self.notify(Notification::AsyncQuestion { title });
        }
        self.refresh_pending_input_preview();
    }

    pub(super) fn handle_question_key(
        &mut self,
        key: KeyEvent,
        activation_key: Option<crate::key_hint::KeyBinding>,
    ) -> bool {
        if self.bottom_pane.has_active_view() {
            return false;
        }
        let forward = self.chat_keymap.edit_queued_message.is_pressed(key);
        let backward = self.chat_keymap.prompt_stack_back.is_pressed(key);
        if self.question_card_owns_escape(key)
            || (backward && self.bottom_pane.focused_sync_question().is_some())
        {
            self.set_question_card_focus(false);
            self.bottom_pane.guard_question_key(
                activation_key.unwrap_or_else(|| key_hint::KeyBinding::from_event(key)),
            );
            return true;
        }
        if self.bottom_pane.focused_sync_question().is_some() {
            self.bottom_pane
                .handle_key_event_with_activation_key(key, activation_key);
            return true;
        }
        if forward
            && self.bottom_pane.no_modal_or_popup_active()
            && self.set_question_card_focus(true)
        {
            return true;
        }
        if key.kind == KeyEventKind::Release {
            return self
                .bottom_pane
                .questions
                .as_ref()
                .is_some_and(|q| q.expanded);
        }
        let expanded = self
            .bottom_pane
            .questions
            .as_ref()
            .is_some_and(|q| q.expanded);
        let editing = expanded
            && self
                .bottom_pane
                .questions
                .as_ref()
                .is_some_and(|q| q.handles_key_as_editing(key));
        if key.kind == KeyEventKind::Press && !editing && (forward || backward) {
            if let Some(questions) = self.bottom_pane.questions.as_mut().filter(|q| q.expanded) {
                if questions.navigate(forward) {
                    self.request_redraw();
                    return true;
                }
                if backward {
                    self.set_question_card_focus(false);
                    return true;
                }
            }
            if expanded
                && forward
                && !self.blocks_direct_input
                && let Some(composer) = self.pop_latest_queued_composer_state()
            {
                if let Some(questions) = &mut self.bottom_pane.questions {
                    questions.set_expanded(/*expanded*/ false);
                }
                self.restore_composer_state(composer);
                self.refresh_pending_input_preview();
                self.request_redraw();
                return true;
            }
            if self.edit_submission_after_questions(expanded, forward) {
                return true;
            }
            return expanded;
        }
        if !expanded {
            return false;
        }
        if key_hint::ctrl(KeyCode::Char('c')).is_press(key) {
            self.on_ctrl_c();
        } else {
            self.bottom_pane.handle_key_event(key);
            let submission = self
                .bottom_pane
                .questions
                .as_mut()
                .and_then(|q| q.submission.take());
            if let Some(submission) = submission {
                let (text, queued) = match submission {
                    QuestionSubmission::Submit(text) => (text, false),
                    QuestionSubmission::Queue(text) => (text, true),
                };
                if self.blocks_direct_input
                    && (!self.is_parent_owned_thread() || self.is_read_only_view())
                {
                    self.add_error_message(PARENT_OWNED_INPUT_MESSAGE.to_string());
                    return true;
                }
                if self.has_misalignment_policy_violation() {
                    return true;
                }
                let main = self.bottom_pane.composer_draft_snapshot();
                let accepted = if queued
                    || self.input_queue_frontend.submissions_paused()
                    || self.is_plan_streaming_in_tui()
                    || self.input_queue.turn.is_pending() && !self.turn_lifecycle.agent_turn_running
                    || self.only_user_shell_commands_running()
                {
                    self.queue_user_message_with_options_and_source(
                        UserMessage::from(text),
                        if self.is_parent_owned_thread() {
                            QueuedInputAction::Literal
                        } else {
                            QueuedInputAction::Plain
                        },
                        Vec::new(),
                        UserMessageSource::QuestionAnswer,
                    )
                } else if self.is_parent_owned_thread() {
                    match self.prepare_subagent_text(
                        text,
                        Vec::new(),
                        UserMessageSource::QuestionAnswer,
                    ) {
                        Ok(input) => {
                            if let Some(questions) = &mut self.bottom_pane.questions {
                                questions.accept_answer();
                            }
                            self.emit_subagent_text(input);
                            self.request_redraw();
                            return true;
                        }
                        Err(message) => {
                            self.add_error_message(message.into());
                            false
                        }
                    }
                } else {
                    self.submit_user_message_with_history_and_shell_escape_policy(
                        UserMessage::from(text),
                        UserMessageHistoryRecord::UserMessageText,
                        ShellEscapePolicy::Disallow,
                        UserMessageSource::QuestionAnswer,
                    )
                    .0
                };
                if accepted {
                    if let Some(questions) = &mut self.bottom_pane.questions {
                        questions.accept_answer();
                    }
                    if self.is_parent_owned_thread() {
                        self.maybe_send_next_queued_input();
                    }
                } else if self.bottom_pane.composer_draft_snapshot() != main {
                    let cursor = main.cursor;
                    self.restore_composer_state_with_prefix(
                        ThreadComposerState {
                            shell_mode: None,
                            text: main.text,
                            disconnected_command: None,
                            text_elements: main.text_elements,
                            local_images: main.local_images,
                            remote_image_urls: main.remote_image_urls,
                            mention_bindings: main.mention_bindings,
                            pending_pastes: main.pending_pastes,
                        },
                        main.command_prefix
                            .unwrap_or(crate::bottom_pane::CommandPrefixHandling::NO_SHELL),
                    );
                    self.bottom_pane.set_composer_cursor(cursor);
                }
            }
        }
        self.request_redraw();
        true
    }
}
