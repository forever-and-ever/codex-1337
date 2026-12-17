//! Key routing and composer-adjacent UI interaction for `ChatWidget`.

use super::clipboard::PendingCopy;
use super::*;
use crate::activation_key_guard::ActivationKeySuppression;
use crate::bottom_pane::BottomPaneView;
use crate::clipboard_copy::CopyStatus;
use crate::clipboard_copy::worker::CopyResult;

/// An input action the app must finish before processing the next key.
#[derive(Debug)]
pub(crate) enum KeyEventAction {
    None,
    CopyLastResponse(Arc<str>),
    PasteImage {
        text_fallback: Option<KeyCode>,
        context: ClipboardPasteContext,
    },
}

impl ChatWidget {
    pub(crate) fn pending_steer_client_id(&self) -> Option<&str> {
        self.input_queue.pending_steer.client_id()
    }

    pub(crate) fn current_patch_approval(&self) -> Option<(ThreadId, &AppServerRequestId)> {
        let patch = self.bottom_pane.current_patch_approval()?;
        Some((patch.thread_id, &patch.id))
    }

    pub(crate) fn clear_composer_selection(&mut self) {
        self.bottom_pane.clear_composer_selection();
    }

    pub(crate) fn end_composer_drag(&mut self) {
        self.bottom_pane.end_composer_drag();
    }

    pub(crate) fn cancel_composer_primary(&mut self) {
        self.bottom_pane.cancel_composer_primary();
    }

    pub(crate) fn copy_composer_selection(
        &mut self,
        event: &crate::tui::TuiEvent,
        copy: impl FnOnce(&str) -> Result<crate::clipboard_copy::CopyStatus, String>,
    ) -> Option<(usize, Result<crate::clipboard_copy::CopyStatus, String>)> {
        self.bottom_pane.copy_composer_selection(event, copy)
    }

    pub(crate) fn copy_composer_selection_on_release(
        &mut self,
        event: crossterm::event::MouseEvent,
        selection_copy: crate::tui::SelectionCopy,
        copy: impl FnOnce(&str, crate::tui::SelectionCopy) -> (CopyResult, Option<Arc<()>>),
    ) -> Option<(usize, Option<CopyResult>)> {
        self.bottom_pane
            .copy_composer_selection_on_release(event, selection_copy, copy)
    }

    pub(crate) fn set_composer_cursor(&mut self, cursor: usize) {
        self.bottom_pane.set_composer_cursor(cursor);
    }

    pub(crate) fn handle_composer_mouse(&mut self, event: crossterm::event::MouseEvent) -> bool {
        self.bottom_pane.handle_composer_mouse(event)
    }

    /// Snapshot the paste target without changing pending submissions. Unlike mouse paste,
    /// a keyboard paste may replace a composer selection or complete an active popup.
    pub(crate) fn clipboard_paste_target(
        &self,
        source: crate::clipboard_copy::SelectionTarget,
        shortcut: Option<KeyCode>,
    ) -> Option<crate::bottom_pane::ClipboardPasteTarget> {
        self.bottom_pane.clipboard_paste_target(source, shortcut)
    }

    pub(crate) fn prepare_composer_mouse(&mut self, event: crossterm::event::MouseEvent) -> bool {
        self.bottom_pane.prepare_composer_mouse(event)
    }

    pub(crate) fn agents_navigation_key_available(&self) -> bool {
        self.bottom_pane.agents_navigation_key_available()
    }

    pub(crate) fn cancel_vim_count(&mut self) {
        self.bottom_pane.cancel_vim_count();
    }

    pub(crate) fn keymap_contexts(&self) -> crate::keymap::KeymapContextSet {
        let contexts = self.bottom_pane.keymap_contexts();
        let contexts = if self.input_queue.pending_steer.is_some()
            && self.bottom_pane.no_modal_or_popup_active()
        {
            contexts.with(crate::keymap::KeymapContext::PendingSteer)
        } else {
            contexts
        };
        contexts
    }

    pub(crate) fn set_key_chord_pending(&mut self, pending: bool) {
        self.bottom_pane.key_chord_pending = pending;
        if pending && !self.has_active_modal() {
            self.bottom_pane.record_composer_activity_at(Instant::now());
        }
    }

    pub(crate) fn take_key_chord_reset(&mut self) -> bool {
        std::mem::take(&mut self.bottom_pane.key_chord_reset_requested)
    }

    pub(crate) fn suppress_current_view_key_until_release(
        &mut self,
        key: KeyBinding,
        activated_at: Instant,
        suppression: ActivationKeySuppression,
    ) {
        self.bottom_pane
            .suppress_current_view_key_until_release(key, activated_at, suppression);
    }

    /// Held keys belong to the terminal input stream across conversation switches.
    pub(crate) fn inherit_view_transition_key_guard(&mut self, previous: &mut Self) {
        if let Some(guard) = previous.bottom_pane.view_transition_key_guard.take() {
            self.set_view_transition_key_guard(guard);
        }
    }

    pub(crate) fn set_view_transition_key_guard(
        &mut self,
        guard: crate::activation_key_guard::ActivationKeyGuard,
    ) {
        self.bottom_pane.view_transition_key_guard = Some(guard);
    }

    pub(crate) fn consume_view_transition_key_event(&mut self, key_event: KeyEvent) -> bool {
        self.bottom_pane
            .consume_view_transition_key_event(key_event)
    }

    #[cfg(test)]
    pub(crate) fn handle_key_event(&mut self, key_event: KeyEvent) -> KeyEventAction {
        self.handle_key_event_with_activation_key(key_event, /*activation_key*/ None)
    }

    pub(crate) fn handle_key_event_with_activation_key(
        &mut self,
        key_event: KeyEvent,
        activation_key: Option<crate::key_hint::KeyBinding>,
    ) -> KeyEventAction {
        if self.handle_quick_dial_menu(key_event) {
            return KeyEventAction::None;
        }
        if self.handle_startup_submission_key(key_event) {
            return KeyEventAction::None;
        }
        if self.handle_question_key(key_event, activation_key) {
            return KeyEventAction::None;
        }
        if self.bottom_pane.has_active_view()
            && !matches!(
                key_event,
                KeyEvent {
                    code: KeyCode::Char(c),
                    modifiers,
                    kind: KeyEventKind::Press,
                    ..
                } if modifiers == KeyModifiers::CONTROL && c.eq_ignore_ascii_case(&'c')
            )
            && (self.bottom_pane.warnings_active()
                || (!key_hint::ctrl(KeyCode::Char('r')).is_press(key_event)
                    && !key_hint::ctrl(KeyCode::Char('u')).is_press(key_event)))
        {
            let should_pause_active_goal = self
                .bottom_pane
                .active_view_will_interrupt_turn_on_key_event(key_event);
            self.bottom_pane
                .handle_key_event_with_activation_key(key_event, activation_key);
            if should_pause_active_goal {
                self.pause_active_goal_for_interrupt();
            }
            if self.bottom_pane.no_modal_or_popup_active() {
                self.on_modal_or_popup_closed();
            }
            return KeyEventAction::None;
        }

        if self.shortcut_overlay_visible() && key_hint::plain(KeyCode::Esc).is_press(key_event) {
            self.bottom_pane
                .handle_key_event_with_activation_key(key_event, activation_key);
            return KeyEventAction::None;
        }

        if matches!(key_event, KeyEvent {
            code: KeyCode::Char(c), modifiers, kind: KeyEventKind::Press, ..
        } if modifiers.contains(KeyModifiers::CONTROL) && c.eq_ignore_ascii_case(&'c'))
        {
            self.on_ctrl_c();
            return KeyEventAction::None;
        }

        if key_event.kind == KeyEventKind::Press
            && self.chat_keymap.open_presets.is_pressed(key_event)
            && self.bottom_pane.no_modal_or_popup_active()
        {
            self.open_quick_dial_menu();
            return KeyEventAction::None;
        }

        if self.chat_keymap.interrupt_turn.is_pressed(key_event)
            && self.bottom_pane.no_modal_or_popup_active()
            && !self.should_handle_vim_insert_escape(key_event)
            && self.pending_image_submission.is_some()
        {
            self.input_queue
                .pending_steer
                .set_interrupt(input_queue::SteerInterrupt::RestoreDraft);
            if self.is_cancellable_work_active() {
                self.requeue_image_submission();
                self.input_queue.recovered_queue = true;
                if self.submit_op(AppCommand::interrupt()) {
                    self.pause_active_goal_for_interrupt();
                }
            } else {
                self.cancel_image_submission();
            }
            return KeyEventAction::None;
        }

        if self.handle_reasoning_shortcut(key_event)
            || self.handle_permission_shortcut(key_event)
            || self.handle_speed_shortcut(key_event)
        {
            self.bottom_pane.clear_quit_shortcut_hint();
            self.quit_shortcut_expires_at = None;
            self.quit_shortcut_key = None;
            return KeyEventAction::None;
        }

        if key_event.kind == KeyEventKind::Press
            && self.copy_last_response_binding.is_pressed(key_event)
        {
            self.bottom_pane.clear_quit_shortcut_hint();
            self.quit_shortcut_expires_at = None;
            self.quit_shortcut_key = None;
            return self.prepare_last_response_copy();
        }

        match key_event {
            KeyEvent {
                code: KeyCode::Char(c),
                modifiers,
                kind: KeyEventKind::Press,
                ..
            } if modifiers.contains(KeyModifiers::CONTROL) && c.eq_ignore_ascii_case(&'d') => {
                if self.on_ctrl_d() {
                    return KeyEventAction::None;
                }
                self.bottom_pane.clear_quit_shortcut_hint();
                self.quit_shortcut_expires_at = None;
                self.quit_shortcut_key = None;
            }
            _ => {
                if let Some(action) =
                    self.image_paste_key_action(key_event, ClipboardPasteContext::Composer)
                {
                    return action;
                }
                if key_event.kind == KeyEventKind::Press {
                    self.bottom_pane.clear_quit_shortcut_hint();
                    self.quit_shortcut_expires_at = None;
                    self.quit_shortcut_key = None;
                }
            }
        }

        if key_event.kind == KeyEventKind::Press
            && self.chat_keymap.edit_pending_steer.is_pressed(key_event)
            && self.bottom_pane.no_modal_or_popup_active()
            && let Some(client_id) = self.pending_steer_client_id().map(str::to_owned)
        {
            self.submit_op(AppCommand::cancel_pending_steer(
                client_id,
                crate::app_command::PendingSteerCancelAction::Edit,
            ));
            return KeyEventAction::None;
        }

        if key_event.kind == KeyEventKind::Press
            && self.chat_keymap.remove_pending_steer.is_pressed(key_event)
            && self.bottom_pane.no_modal_or_popup_active()
            && let Some(client_id) = self.pending_steer_client_id().map(str::to_owned)
        {
            self.submit_op(AppCommand::cancel_pending_steer(
                client_id,
                crate::app_command::PendingSteerCancelAction::Remove,
            ));
            return KeyEventAction::None;
        }

        if self.handle_queued_message_key(key_event) {
            return KeyEventAction::None;
        }

        const REVIEW_STEER_UNAVAILABLE_MESSAGE: &str = "Steer messages aren't supported during /review. Press Ctrl+C now to cancel the review.";

        if self.chat_keymap.send_pending_steer.is_pressed(key_event)
            && self.review.is_review_mode
            && (self.input_queue.pending_steer.is_some()
                || !self.input_queue.rejected_steers_queue.is_empty())
            && self.bottom_pane.is_task_running()
            && self.bottom_pane.no_modal_or_popup_active()
            && !self.should_handle_vim_insert_escape(key_event)
        {
            self.add_warning_message(REVIEW_STEER_UNAVAILABLE_MESSAGE.to_string());
            return KeyEventAction::None;
        }

        if self.chat_keymap.send_pending_steer.is_pressed(key_event)
            && self.input_queue.pending_steer.is_some()
            && self.bottom_pane.is_task_running()
            && self.bottom_pane.no_modal_or_popup_active()
            && !self.should_handle_vim_insert_escape(key_event)
        {
            if !self.can_interrupt_for_steer() {
                return KeyEventAction::None;
            }
            self.input_queue
                .pending_steer
                .set_interrupt(input_queue::SteerInterrupt::SubmitAsTurn);
            if self.submit_op(AppCommand::interrupt()) {
                self.pause_active_goal_for_interrupt();
            } else {
                self.input_queue
                    .pending_steer
                    .set_interrupt(input_queue::SteerInterrupt::RestoreDraft);
            }
            return KeyEventAction::None;
        }

        if self.handle_plugins_popup_key_event(key_event) {
            return KeyEventAction::None;
        }

        match key_event {
            KeyEvent {
                code: KeyCode::BackTab,
                kind: KeyEventKind::Press,
                ..
            } if self.collaboration_modes_enabled()
                && !self.bottom_pane.is_task_running()
                && self.bottom_pane.no_modal_or_popup_active() =>
            {
                if self.blocks_direct_input {
                    self.add_error_message(PARENT_OWNED_INPUT_MESSAGE.to_string());
                } else {
                    self.cycle_collaboration_mode();
                }
            }
            _ => {
                let had_modal_or_popup = !self.bottom_pane.no_modal_or_popup_active();
                let should_pause_active_goal =
                    self.bottom_pane.should_interrupt_running_task(key_event);
                let input_result = self
                    .bottom_pane
                    .handle_key_event_with_activation_key(key_event, activation_key);
                if matches!(
                    input_result,
                    InputResult::None | InputResult::ParentOwnedInputBlocked
                ) {
                    self.refresh_startup_recovery();
                }
                crate::startup_recovery::submitted(&input_result);
                self.sync_backend_banner_view();
                if should_pause_active_goal {
                    self.pause_active_goal_for_interrupt();
                }
                self.handle_composer_input_result(input_result, had_modal_or_popup);
            }
        }
        KeyEventAction::None
    }

    pub(super) fn allows_image_attachment(&mut self, context: ClipboardPasteContext) -> bool {
        if self.has_active_view() {
            return false;
        }
        if context == ClipboardPasteContext::Composer && !self.current_model_supports_images() {
            self.add_to_history(history_cell::new_warning_event(
                self.image_inputs_not_supported_message(),
            ));
            self.request_redraw();
            return false;
        }
        true
    }

    pub(crate) fn attach_image(&mut self, path: PathBuf, context: ClipboardPasteContext) {
        self.attach_images([path], context);
    }

    pub(crate) fn attach_images(
        &mut self,
        paths: impl IntoIterator<Item = PathBuf>,
        context: ClipboardPasteContext,
    ) {
        if !self.allows_image_attachment(context) {
            return;
        }
        if context == ClipboardPasteContext::DraftHandoff {
            self.bottom_pane.settle_before_handoff_image();
        }
        self.bottom_pane.attach_images(paths);
        self.refresh_startup_recovery();
        self.request_redraw();
    }

    pub(crate) fn composer_text_revision(&self) -> u64 {
        self.bottom_pane.composer_text_revision()
    }

    pub(crate) fn composer_text_with_pending(&self) -> String {
        self.bottom_pane.composer_text_with_pending()
    }

    pub(crate) fn apply_external_edit(&mut self, text: String) {
        self.bottom_pane.apply_external_edit(text);
        self.refresh_startup_recovery();
        self.request_redraw();
    }

    pub(crate) fn external_editor_state(&self) -> ExternalEditorState {
        self.external_editor_state
    }

    pub(crate) fn set_external_editor_state(&mut self, state: ExternalEditorState) {
        self.external_editor_state = state;
    }

    pub(crate) fn set_footer_hint_override(&mut self, items: Option<Vec<(String, String)>>) {
        self.quick_dial_menu = false;
        if items.is_some() {
            // Active input instructions supersede transient feedback from a previous action.
            self.bottom_pane
                .show_footer_flash(Line::default(), Duration::ZERO);
        }
        self.bottom_pane.set_footer_hint_override(items);
    }

    pub(crate) fn dismiss_bottom_pane_view(&mut self, id: &'static str) {
        self.bottom_pane.dismiss_view_by_id(id);
    }

    pub(crate) fn show_selection_view(&mut self, params: SelectionViewParams) {
        self.bottom_pane.show_selection_view(params);
        self.request_redraw();
    }

    pub(crate) fn show_bottom_pane_view(&mut self, view: Box<dyn BottomPaneView>) {
        self.bottom_pane.show_view(view);
        self.request_redraw();
    }

    pub(crate) fn replace_bottom_pane_view_if_present(
        &mut self,
        view_id: &'static str,
        view: Box<dyn BottomPaneView>,
    ) {
        self.bottom_pane.replace_view_if_present(view_id, view);
    }

    pub(crate) fn selected_index_for_present_view(&self, view_id: &'static str) -> Option<usize> {
        self.bottom_pane.selected_index_for_present_view(view_id)
    }

    pub(crate) fn selected_index_for_active_view(&self, view_id: &'static str) -> Option<usize> {
        self.bottom_pane.selected_index_for_active_view(view_id)
    }

    pub(crate) fn replace_selection_view_if_present(
        &mut self,
        view_id: &'static str,
        params: SelectionViewParams,
    ) -> bool {
        self.bottom_pane
            .replace_selection_view_if_present(view_id, params)
    }

    pub(crate) fn shortcut_overlay_visible(&self) -> bool {
        self.bottom_pane.shortcut_overlay_visible()
    }

    pub(crate) fn handle_shortcut_view_key(&mut self, key: KeyEvent) -> bool {
        self.bottom_pane.handle_shortcut_view_key(key)
    }

    pub(crate) fn no_modal_or_popup_active(&self) -> bool {
        self.bottom_pane.no_modal_or_popup_active()
    }

    pub(crate) fn completion_can_yield_focus(&self) -> bool {
        self.bottom_pane.completion_can_yield_focus()
    }

    pub(crate) fn can_launch_external_editor(&self) -> bool {
        !self.is_read_only_view() && self.bottom_pane.can_launch_external_editor()
    }

    pub(crate) fn can_run_ctrl_l_clear_now(&mut self) -> bool {
        // Ctrl+L is not a slash command, but it follows /clear's current rule:
        // block while a task is running.
        if !self.bottom_pane.is_task_running() {
            return true;
        }

        let message = "Ctrl+L is disabled while a task is in progress.".to_string();
        self.add_to_history(history_cell::new_error_event(message));
        self.request_redraw();
        false
    }

    /// Capture the last response for the app to copy before processing another key.
    pub(super) fn prepare_last_response_copy(&mut self) -> KeyEventAction {
        self.app_event_tx.send(AppEvent::FollowTranscript);
        let action = match self.transcript.last_agent_markdown.as_deref() {
            Some(markdown) if !markdown.is_empty() => {
                KeyEventAction::CopyLastResponse(markdown.into())
            }
            _ => {
                self.add_error_message("No agent response to copy".into());
                KeyEventAction::None
            }
        };
        self.request_redraw();
        action
    }

    /// Report a selection copy in the footer without adding history.
    pub(crate) fn show_selection_copy_result(&mut self, result: CopyResult) {
        if let Ok(CopyStatus::Pending(id)) = result {
            self.pending_clipboard = Some(PendingCopy::Selection(id));
        }
        self.show_clipboard_flash(&result);
    }

    #[cfg(test)]
    pub(crate) fn last_agent_markdown_text(&self) -> Option<&str> {
        self.transcript.last_agent_markdown.as_deref()
    }

    pub(super) fn show_rename_prompt(&mut self) {
        if !self.ensure_thread_rename_allowed() {
            return;
        }
        let tx = self.app_event_tx.clone();
        let drafting = self.session_draft.is_some();
        let existing_name = self.thread_display_name().filter(|name| !name.is_empty());
        let title = if existing_name.is_some() {
            "Rename thread"
        } else {
            "Name thread"
        };
        let suggestion_request = self
            .thread_id
            .map(|thread_id| (thread_id, uuid::Uuid::new_v4()));
        let mut view = CustomPromptView::new(
            title.to_string(),
            "Type a name and press Enter".to_string(),
            /*initial_text*/ existing_name.unwrap_or_default().to_string(),
            /*context_label*/ None,
            Box::new(move |name: String| {
                let Some(name) = normalize_thread_name(&name) else {
                    tx.send(AppEvent::InsertHistoryCell(Box::new(
                        history_cell::new_error_event("Thread name cannot be empty.".to_string()),
                    )));
                    return;
                };
                if drafting {
                    tx.send(AppEvent::ProviderModel(
                        crate::app::ProviderModelEvent::DraftName(name),
                    ));
                } else {
                    tx.set_thread_name(name);
                }
            }),
        );
        if let Some((_, request_id)) = suggestion_request {
            view = view.with_text_suggestion(
                request_id,
                "Generating a title suggestion…".to_string(),
                "Suggested from this conversation".to_string(),
            );
        }
        self.bottom_pane.show_text_prompt(view);
        if let Some((thread_id, request_id)) = suggestion_request {
            self.app_event_tx.send(AppEvent::SuggestThreadName {
                thread_id,
                request_id,
            });
        }
    }

    pub(crate) fn apply_thread_name_suggestion(
        &mut self,
        thread_id: ThreadId,
        request_id: uuid::Uuid,
        suggestion: Option<&str>,
    ) {
        if self.thread_id == Some(thread_id) {
            self.bottom_pane
                .apply_text_suggestion(request_id, suggestion);
        }
    }

    pub(super) fn ensure_thread_rename_allowed(&mut self) -> bool {
        match self.thread_rename_block_message.clone() {
            Some(message) => {
                self.add_error_message(message);
                false
            }
            None => true,
        }
    }

    pub(crate) fn handle_paste(&mut self, text: String) {
        self.cancel_quick_dial_menu();
        if (self.is_read_only_view() || self.has_provider_error())
            && !self.bottom_pane.has_active_view()
        {
            return;
        }
        if !self.startup_submission_has_protected_input() {
            self.cancel_startup_submission();
        }
        self.bottom_pane.handle_paste(text);
        self.refresh_startup_recovery();
    }

    pub(crate) fn is_in_paste_burst(&self) -> bool {
        self.bottom_pane.is_in_paste_burst()
    }

    pub(crate) fn flush_pending_composer_input(&mut self) {
        self.bottom_pane.flush_pending_composer_input();
    }

    // True defers the regular draw and schedules another tick. A preview may still paint.
    pub(crate) fn handle_paste_burst_tick(&mut self, frame_requester: FrameRequester) -> bool {
        let flushed = self.bottom_pane.flush_paste_burst_if_due();
        self.finish_paste_burst_tick(frame_requester, flushed)
    }

    pub(crate) fn prepare_typing_preview(&mut self) -> bool {
        self.external_editor_state == ExternalEditorState::Closed
            && self.bottom_pane.prepare_typing_preview()
    }

    pub(crate) fn finish_typing_preview(&mut self) {
        self.bottom_pane.finish_typing_preview();
    }

    fn finish_paste_burst_tick(&mut self, frame_requester: FrameRequester, flushed: bool) -> bool {
        if flushed {
            self.refresh_startup_recovery();
        }
        // Keep the classification timer running even when this draw can preview a single key.
        if self.is_in_paste_burst() {
            frame_requester.schedule_maintenance_in(
                crate::bottom_pane::ChatComposer::recommended_paste_flush_delay(),
            );
            true
        } else {
            false
        }
    }

    /// Handles a Ctrl+C press at the chat-widget layer.
    ///
    /// Modals, search, and draft clearing take precedence over cancelling active work. With an
    /// empty entry, interruption restores pending input without sending pending steering.
    ///
    /// When the double-press quit shortcut is enabled, pressing the same shortcut again before
    /// expiry requests a shutdown-first quit; otherwise an idle, empty composer quits immediately.
    pub(super) fn on_ctrl_c(&mut self) {
        let key = key_hint::ctrl(KeyCode::Char('c'));
        let modal_or_popup_active = !self.bottom_pane.no_modal_or_popup_active();
        let should_pause_active_goal = self
            .bottom_pane
            .active_view_will_interrupt_turn_on_key_event(KeyEvent::new(
                KeyCode::Char('c'),
                KeyModifiers::CONTROL,
            ));
        if self.bottom_pane.on_ctrl_c() == CancellationEvent::Handled {
            self.refresh_startup_recovery();
            if DOUBLE_PRESS_QUIT_SHORTCUT_ENABLED {
                if modal_or_popup_active {
                    self.quit_shortcut_expires_at = None;
                    self.quit_shortcut_key = None;
                    self.bottom_pane.clear_quit_shortcut_hint();
                } else {
                    self.arm_quit_shortcut(key);
                }
            }
            if should_pause_active_goal {
                self.input_queue
                    .pending_steer
                    .set_interrupt(input_queue::SteerInterrupt::RestoreDraft);
                self.pause_active_goal_for_interrupt();
            }
            if modal_or_popup_active && self.bottom_pane.no_modal_or_popup_active() {
                self.on_modal_or_popup_closed();
            }
            return;
        }

        self.input_queue
            .pending_steer
            .set_interrupt(input_queue::SteerInterrupt::RestoreDraft);
        if self
            .bottom_pane
            .selected_index_for_active_view(crate::app::AGENTS_OVERVIEW_VIEW_ID)
            .is_some()
        {
            self.request_quit_without_confirmation();
            return;
        }

        if self.pending_image_submission.is_some() {
            if self.is_cancellable_work_active() {
                self.requeue_image_submission();
                self.input_queue.recovered_queue = true;
            } else {
                self.cancel_image_submission();
                return;
            }
        }

        if !DOUBLE_PRESS_QUIT_SHORTCUT_ENABLED {
            if self.is_cancellable_work_active() {
                self.quit_shortcut_expires_at = None;
                self.quit_shortcut_key = None;
                self.bottom_pane.clear_quit_shortcut_hint();
                if self.submit_op(AppCommand::interrupt()) {
                    self.pause_active_goal_for_interrupt();
                }
            } else {
                self.request_quit_without_confirmation();
            }
            return;
        }

        if self.quit_shortcut_active_for(key) {
            self.quit_shortcut_expires_at = None;
            self.quit_shortcut_key = None;
            self.request_quit_without_confirmation();
            return;
        }

        self.arm_quit_shortcut(key);

        if self.is_cancellable_work_active() && self.submit_op(AppCommand::interrupt()) {
            self.pause_active_goal_for_interrupt();
        }
    }

    pub(super) fn is_ctrl_d_press(key: KeyEvent) -> bool {
        matches!(
            key,
            KeyEvent {
                code: KeyCode::Char(c),
                modifiers,
                kind: KeyEventKind::Press,
                ..
            } if modifiers.contains(KeyModifiers::CONTROL) && c.eq_ignore_ascii_case(&'d')
        )
    }

    /// Handles a Ctrl+D press at the chat-widget layer.
    ///
    /// Ctrl-D only participates in quit when the composer is empty and no modal/popup is active.
    /// Otherwise it should be routed to the active view and not attempt to quit.
    pub(super) fn on_ctrl_d(&mut self) -> bool {
        let key = key_hint::ctrl(KeyCode::Char('d'));
        if !DOUBLE_PRESS_QUIT_SHORTCUT_ENABLED {
            if !self.bottom_pane.composer_is_empty() || !self.bottom_pane.no_modal_or_popup_active()
            {
                return false;
            }

            self.request_quit_without_confirmation();
            return true;
        }

        if self.quit_shortcut_active_for(key) {
            self.quit_shortcut_expires_at = None;
            self.quit_shortcut_key = None;
            self.request_quit_without_confirmation();
            return true;
        }

        if !self.bottom_pane.composer_is_empty() || !self.bottom_pane.no_modal_or_popup_active() {
            return false;
        }

        self.arm_quit_shortcut(key);
        true
    }

    /// True if `key` matches the armed quit shortcut and the window has not expired.
    fn quit_shortcut_active_for(&self, key: KeyBinding) -> bool {
        self.quit_shortcut_key == Some(key)
            && self
                .quit_shortcut_expires_at
                .is_some_and(|expires_at| Instant::now() < expires_at)
    }

    /// Arm the double-press quit shortcut and show the footer hint.
    ///
    /// This keeps the state machine (`quit_shortcut_*`) in `ChatWidget`, since
    /// it is the component that interprets Ctrl+C vs Ctrl+D and decides whether
    /// quitting is currently allowed, while delegating rendering to `BottomPane`.
    pub(super) fn arm_quit_shortcut(&mut self, key: KeyBinding) {
        self.quit_shortcut_expires_at = Instant::now()
            .checked_add(QUIT_SHORTCUT_TIMEOUT)
            .or_else(|| Some(Instant::now()));
        self.quit_shortcut_key = Some(key);
        self.bottom_pane.show_quit_shortcut_hint(key);
    }

    // Review mode counts as cancellable work so Ctrl+C interrupts instead of quitting.
    fn is_cancellable_work_active(&self) -> bool {
        self.bottom_pane.is_task_running() || self.review.is_review_mode
    }

    pub(crate) fn is_agent_turn_running(&self) -> bool {
        self.turn_lifecycle.agent_turn_running
    }

    pub(crate) fn is_active_goal_turn_running(&self) -> bool {
        self.turn_lifecycle.agent_turn_running
            && self
                .current_goal_status
                .as_ref()
                .is_some_and(GoalStatusState::is_active)
    }

    pub(crate) fn pause_active_goal_for_interrupt(&self) {
        if !self.is_active_goal_turn_running() {
            return;
        }
        let Some(thread_id) = self.thread_id else {
            return;
        };
        self.app_event_tx.send(AppEvent::SetThreadGoalStatus {
            thread_id,
            status: AppThreadGoalStatus::Paused,
        });
    }
}
