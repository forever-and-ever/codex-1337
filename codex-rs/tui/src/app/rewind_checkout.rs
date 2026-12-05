//! The only write path from the browser. Keep the old preview and draft until the server has
//! admitted the guarded cutover. Hydration is a separate read: failure cannot undo the cutover.

use std::sync::Arc;

use codex_app_server_client::AppServerEvent;
use codex_app_server_protocol::RequestId;
use codex_app_server_protocol::ServerNotification;
use codex_app_server_protocol::SortDirection;
use codex_app_server_protocol::ThreadBranchAction;
use codex_app_server_protocol::ThreadBranchesCheckoutParams;
use codex_app_server_protocol::ThreadBranchesPageParams;
use codex_app_server_protocol::ThreadItemPayload;
use codex_app_server_protocol::ThreadRevertResponse;
use uuid::Uuid;

use super::App;
use super::AppServerSession;
use super::Phase;
use super::Rewind;
use super::RewindStatus;
use super::UiRequestKind;
use super::UiRequestScope;
use super::UserMessage;
use super::tui;
use crate::app::TypedRequestError;
use crate::app::app_server_event_targets::ServerNotificationThreadTarget;
use crate::app::app_server_event_targets::server_notification_thread_target;
use crate::app::app_server_event_targets::server_request_thread_id;
use crate::app::transcript_splice::TranscriptSplice;
use crate::app::turn_submissions::DraftDisposition;
use crate::app::turn_submissions::DraftOrigin;
use crate::app::turn_submissions::SubmissionDraft;
use crate::app::turn_submissions::SubmissionFailure;
use crate::app_event::AppEvent;
use crate::app_server_session::history_job::PreparedHistory;
use crate::app_server_session::history_job::after_branch_checkout;
use crate::app_server_session::typed_requests::SessionRpc;
use crate::bottom_pane::MentionBinding;
use crate::chatwidget::ReplayKind;
use crate::chatwidget::ThreadInputState;
use crate::chatwidget::ThreadInputStateRestoreMode;
use crate::chatwidget::mention_bindings_from_user_inputs;
use crate::history_cell::ImagePathOrigin;

pub(super) struct Checkout {
    id: Uuid,
    effect: Effect,
    input: Option<ThreadInputState>,
    selection: Option<Arc<dyn super::HistoryCell>>,
    observed_cutover: bool,
    deferred: Vec<AppServerEvent>,
}

pub(super) enum Intent {
    Keep,
    Edit {
        anchor: super::PromptAnchor,
        prompt: UserMessage,
    },
}

enum Effect {
    Verify,
    Switch,
    Edit(UserMessage),
}

enum CheckoutDenial {
    Refused(String),
    Uncertain(String),
    Committed(String),
}

pub(crate) struct CheckoutFinished {
    id: Uuid,
    response: ThreadRevertResponse,
    history: Option<PreparedHistory>,
}

impl std::fmt::Debug for CheckoutFinished {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CheckoutFinished")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl App {
    pub(super) fn rewind_commit_refusal(
        &self,
        thread_id: crate::app::ThreadId,
    ) -> Option<&'static str> {
        (self.reconnect.offline
            || self.pending_revert.is_some()
            || self.pending_server_profiles.contains_key(&thread_id)
            || self.chat_widget.is_task_running()
            || self.chat_widget.rewind_has_pending_input()
            || self.chat_widget.has_misalignment_policy_violation())
        .then_some("Wait for pending work before switching history.")
    }

    pub(super) fn checkout_rewind(&mut self, server: &AppServerSession, intent: Intent) {
        let Some(rewind) = &self.rewind else {
            return;
        };
        if rewind
            .read
            .as_ref()
            .is_some_and(|read| !matches!(read.destination, super::Destination::More { .. }))
        {
            return;
        }
        let id = Uuid::new_v4();
        let thread_id = rewind.thread_id;
        if let Some(reason) = self.rewind_commit_refusal(thread_id) {
            self.chat_widget
                .set_rewind_status(RewindStatus::Notice(reason.into()));
            return;
        }
        let Some(rewind) = &mut self.rewind else {
            return;
        };
        let Some(metadata) = rewind.metadata.branches() else {
            return;
        };
        if self.app_server_target.uses_remote_workspace()
            && matches!(&intent, Intent::Edit { prompt, .. }
                if !prompt.local_images.is_empty() || prompt.text.trim_start().starts_with(['/', '!']))
        {
            self.chat_widget.set_rewind_status(RewindStatus::Notice(
                "This remote prompt can't be restored safely.".into(),
            ));
            return;
        }
        let (action, effect, selected_text) = match intent {
            Intent::Keep => {
                let effect = if metadata.live.leaf_id == metadata.leaf_id {
                    Effect::Verify
                } else {
                    Effect::Switch
                };
                (ThreadBranchAction::Checkout, effect, None)
            }
            Intent::Edit { anchor, prompt } => {
                let text = prompt.text.clone();
                (
                    ThreadBranchAction::Edit {
                        before_turn_id: anchor.turn_id,
                        before_item_id: anchor.item_id,
                    },
                    Effect::Edit(prompt),
                    Some(text),
                )
            }
        };
        let params = ThreadBranchesCheckoutParams {
            thread_id: thread_id.to_string(),
            expected: metadata.live.clone(),
            leaf_id: metadata.leaf_id.clone(),
            action,
        };
        rewind.cancel_read();
        let selection = match std::mem::replace(&mut rewind.phase, Phase::Unconfirmed) {
            Phase::Browsing(prompt) => prompt,
            other => {
                rewind.phase = other;
                return;
            }
        };
        rewind.phase = Phase::CheckingOut(Box::new(Checkout {
            id,
            effect,
            input: self.chat_widget.capture_thread_input_state(),
            selection,
            observed_cutover: false,
            deferred: Vec::new(),
        }));
        self.chat_widget.set_rewind_status(RewindStatus::Applying);
        self.request_server(
            server,
            UiRequestScope::Thread(thread_id),
            UiRequestKind::Mutation,
            "switch chat history",
            move |handle| async move {
                let mention_bindings = if let ThreadBranchAction::Edit {
                    before_turn_id,
                    before_item_id,
                } = &params.action
                    && let Some(text) = selected_text
                {
                    let page = match handle
                        .thread_branches_page(
                            RequestId::String(format!("rewind-prompt-{id}")),
                            ThreadBranchesPageParams {
                                thread_id: params.thread_id.clone(),
                                leaf_id: params.leaf_id.clone(),
                                anchor_turn_id: Some(before_turn_id.clone()),
                                cursor: None,
                                sort_direction: Some(SortDirection::Asc),
                                limit: Some(1),
                            },
                        )
                        .await
                    {
                        Ok(page) => page,
                        Err(error) => {
                            return Ok(Err(format!("Could not load the selected prompt: {error}")));
                        }
                    };
                    let content = page
                        .data
                        .first()
                        .filter(|turn| &turn.id == before_turn_id)
                        .and_then(|turn| {
                            turn.item_payloads().find_map(|item| match item {
                                ThreadItemPayload::UserMessage { id, content, .. }
                                    if id == before_item_id =>
                                {
                                    Some(content)
                                }
                                _ => None,
                            })
                        });
                    let Some(content) = content else {
                        return Ok(Err("The selected prompt could not be loaded.".into()));
                    };
                    mention_bindings_from_user_inputs(content, &text)
                } else {
                    Vec::new()
                };
                handle
                    .thread_branches_checkout(
                        RequestId::String(format!("rewind-checkout-{id}")),
                        params,
                    )
                    .await
                    .map(|response| Ok((response, mention_bindings)))
            },
            move |app, server, result| {
                match result {
                    Ok(Ok((response, mention_bindings))) => {
                        app.rewind_checkout_acknowledged(server, id, response, mention_bindings);
                    }
                    Ok(Err(error)) => {
                        app.rewind_checkout_denied(id, CheckoutDenial::Refused(error));
                    }
                    Err(error) => {
                        let denial = match error {
                            SubmissionFailure::Rejected(TypedRequestError::Server {
                                source,
                                ..
                            }) if source
                                .data
                                .as_ref()
                                .is_some_and(|data| data["historyChanged"] == true) =>
                            {
                                CheckoutDenial::Committed(error.to_string())
                            }
                            SubmissionFailure::Rejected(TypedRequestError::Server {
                                source,
                                ..
                            }) if matches!(source.code, -32602..=-32600)
                                || source
                                    .data
                                    .as_ref()
                                    .is_some_and(|data| data["historyChanged"] == false) =>
                            {
                                CheckoutDenial::Refused(error.to_string())
                            }
                            _ => CheckoutDenial::Uncertain(error.to_string()),
                        };
                        app.rewind_checkout_denied(id, denial);
                    }
                }
                Ok(())
            },
        );
    }

    fn rewind_checkout_acknowledged(
        &mut self,
        server: &AppServerSession,
        id: Uuid,
        response: ThreadRevertResponse,
        mention_bindings: Vec<MentionBinding>,
    ) {
        let Some(rewind) = &mut self.rewind else {
            return;
        };
        let Phase::CheckingOut(pending) = &mut rewind.phase else {
            return;
        };
        if pending.id != id {
            return;
        }
        if matches!(pending.effect, Effect::Verify) {
            let deferred = std::mem::take(&mut pending.deferred);
            rewind.phase = Phase::Settled;
            if let Some(preview) = &mut rewind.preview {
                preview.view.set_highlight(None);
            }
            self.chat_widget.dismiss_rewind();
            if !deferred.is_empty() {
                self.app_event_tx
                    .send(AppEvent::RewindDeferredEvents(deferred));
            }
            return;
        }
        pending.observed_cutover = true;
        if let Effect::Edit(prompt) = &mut pending.effect {
            prompt.mention_bindings = mention_bindings;
        }
        let thread = rewind.thread_id;
        let image_origin = if self.app_server_target.uses_remote_workspace() {
            ImagePathOrigin::Remote
        } else {
            ImagePathOrigin::Local
        };
        let fallback = response.clone();
        self.request_server(
            server,
            UiRequestScope::Thread(thread),
            UiRequestKind::ReadOnly,
            "refresh switched chat",
            move |handle| async move { Ok(after_branch_checkout(&handle, response, image_origin).await) },
            move |app, _, result| {
                let (response, history) = match result {
                    Ok((response, history)) => (response, Some(history)),
                    Err(error) => {
                        tracing::warn!(%error, "switch succeeded but history refresh did not finish");
                        (fallback, None)
                    }
                };
                app.app_event_tx.send(AppEvent::RewindCheckoutFinished(Box::new(CheckoutFinished {
                    id, response, history,
                })));
                Ok(())
            },
        );
    }

    fn rewind_checkout_denied(&mut self, id: Uuid, denial: CheckoutDenial) {
        let Some(rewind) = &mut self.rewind else {
            return;
        };
        let Phase::CheckingOut(pending) = &mut rewind.phase else {
            return;
        };
        if pending.id != id {
            return;
        }
        if !pending.deferred.is_empty() {
            self.app_event_tx
                .send(AppEvent::RewindDeferredEvents(std::mem::take(
                    &mut pending.deferred,
                )));
        }
        let thread_id = rewind.thread_id;
        let message = match denial {
            CheckoutDenial::Refused(error) => {
                tracing::warn!(%error, "switching chat history was rejected");
                rewind.phase = Phase::Browsing(pending.selection.take());
                format!("Could not switch history: {error}")
            }
            CheckoutDenial::Uncertain(error) => {
                tracing::warn!(%error, "history switch remains unconfirmed");
                rewind.phase = Phase::Unconfirmed;
                "Switch unconfirmed. Reconnect to reopen · esc agents".into()
            }
            CheckoutDenial::Committed(error) => {
                tracing::warn!(%error, "branch changed but its runtime could not reload");
                rewind.phase = Phase::Unconfirmed;
                "History changed. Reopen this chat · esc agents".into()
            }
        };
        let unconfirmed = matches!(rewind.phase, Phase::Unconfirmed);
        if unconfirmed {
            self.ensure_thread_channel(thread_id).mark_replay_only();
        }
        if self.chat_widget.thread_id() == Some(thread_id) {
            if unconfirmed {
                self.chat_widget.set_queue_autosend_suppressed(true);
            }
            self.chat_widget
                .set_rewind_status(RewindStatus::Notice(message));
        }
    }

    pub(in crate::app) async fn finish_rewind_checkout(
        &mut self,
        tui: &mut tui::Tui,
        server: &mut AppServerSession,
        finished: CheckoutFinished,
    ) {
        let CheckoutFinished {
            id,
            response,
            history,
        } = finished;
        let Some(Rewind {
            thread_id,
            epoch,
            phase: Phase::CheckingOut(checkout),
            ..
        }) = &mut self.rewind
        else {
            return;
        };
        if checkout.id != id || *epoch != self.server_operations.epoch() {
            return;
        }
        let thread_id = *thread_id;
        let prompt = match std::mem::replace(&mut checkout.effect, Effect::Switch) {
            Effect::Edit(prompt) => Some(prompt),
            Effect::Switch | Effect::Verify => None,
        };
        let deferred = std::mem::take(&mut checkout.deferred);
        let original_input = checkout.input.take();
        let displayed = self.chat_widget.thread_id() == Some(thread_id);
        let (turns, hydrated) = match history {
            Some(PreparedHistory {
                result: Ok(thread),
                observation,
            }) => {
                observation.apply(server);
                (thread.turns, true)
            }
            history => {
                if let Some(PreparedHistory {
                    result: Err(error), ..
                }) = history
                {
                    tracing::warn!(%error, "history switched but initial history loading failed");
                }
                server.apply_prompt_revert(thread_id, &[], &response);
                (Vec::new(), false)
            }
        };
        if let Some(channel) = self.thread_event_channels.get(&thread_id) {
            let mut store = channel.store.lock().await;
            // Only discard traffic from before the cutover; a writer may have begun work on the
            // installed branch after the mutation was accepted.
            let marker = store.buffer.iter().rposition(|event| {
                matches!(event, crate::app::ThreadBufferedEvent::Notification(notification)
                    if matches!(notification.as_ref(), ServerNotification::ThreadReverted(_)))
            });
            let after_cut = marker
                .map(|index| store.buffer.split_off(index + 1))
                .unwrap_or_default();
            store.buffer.clear();
            if let Some(mut session) = store.session.clone() {
                session.rollout_path.clone_from(&response.thread.path);
                if self.primary_thread_id == Some(thread_id) {
                    self.primary_session_configured = Some(session.clone());
                }
                store.set_session(session, turns.clone());
            } else {
                store.set_turns(turns.clone());
            }
            for event in after_cut {
                if let crate::app::ThreadBufferedEvent::Notification(notification) = event {
                    store.push_notification(*notification);
                }
            }
        }
        self.invalidate_prompt_badges();
        if !displayed {
            if let Some(prompt) = prompt {
                let recovered = self
                    .agents_overview
                    .input_states
                    .remove(&thread_id)
                    .or(original_input);
                if let Some(mut recovered) = recovered {
                    recovered.recover_submission_drafts(
                        vec![SubmissionDraft {
                            client_id: Uuid::new_v4().to_string(),
                            message: prompt,
                            origin: DraftOrigin::Message {
                                source: crate::chatwidget::UserMessageSource::Prompt,
                            },
                        }],
                        DraftDisposition::Edit,
                    );
                    self.agents_overview
                        .input_states
                        .insert(thread_id, recovered);
                }
            }
            self.close_rewind();
            self.resume_rewind_events(server, deferred).await;
            return;
        }
        let edit = prompt.is_some();
        let input = self.chat_widget.capture_thread_input_state();
        self.chat_widget.set_queue_autosend_suppressed(true);
        self.chat_widget
            .reset_after_prompt_revert(response.thread.path, &turns);
        self.chat_widget.restore_thread_input_state(
            input,
            ThreadInputStateRestoreMode {
                preserve_in_flight_turn: false,
            },
        );
        if let Some(prompt) = prompt {
            self.chat_widget.restore_user_message_to_composer(prompt);
        }
        let history_start = self
            .transcript_cells
            .iter()
            .take_while(|cell| crate::history_cell::is_session_history_prefix_cell(cell.as_ref()))
            .count();
        self.commit_transcript_splice(
            tui,
            TranscriptSplice::Members {
                range: history_start..self.transcript_cells.len(),
                cells: Vec::new(),
                retained: Vec::new(),
            },
        );
        self.code_mode_transcript.retain(&self.transcript_cells);
        self.native_history.retain(&self.transcript_cells);
        self.transcript_view.jump_to_latest();
        self.transcript_view.cancel_search();
        self.deferred_history_lines.clear();
        self.last_rendered_history_tail = None;
        self.last_thread_usage_status_cell = None;
        self.pending_thread_usage_history_refresh = false;
        self.scrollback_has_older_history = server.has_older_history(thread_id);
        self.recap.reset_for_new_thread(std::time::Instant::now());
        self.recap
            .seed_from_turns(&turns, std::time::Instant::now());
        self.chat_widget.replay_backend_thread_turns(
            turns,
            ReplayKind::ThreadSnapshot,
            &self.app_server_target,
        );
        // Replay enqueues the saved cells; fold them before delivering subsequent live turns.
        self.app_event_tx
            .send(AppEvent::FoldReplayedResponses(thread_id));
        if let Some(rewind) = &mut self.rewind
            && let Some(preview) = &mut rewind.preview
            && !edit
        {
            rewind.phase = Phase::Settled;
            preview.view.set_highlight(None);
            self.chat_widget.dismiss_rewind();
        } else {
            self.close_rewind();
        }
        self.chat_widget.set_queue_autosend_suppressed(false);
        if edit {
            self.chat_widget.emit_prompt_edit_thread_event();
        }
        if !hydrated {
            self.chat_widget.add_info_message(
                "History switched, but the chat could not be loaded. Scroll up to retry.".into(),
                None,
            );
        }
        self.resume_rewind_events(server, deferred).await;
        tui.frame_requester().schedule_frame();
    }

    /// After the cutover marker, hold new events for this thread until the bounded replacement
    /// snapshot is installed. Otherwise a live turn can start on the new branch and then be
    /// overwritten in the widget by a late history continuation.
    pub(in crate::app) fn defer_rewind_server_event(
        &mut self,
        event: AppServerEvent,
    ) -> Option<AppServerEvent> {
        let Some(Rewind {
            thread_id,
            phase: Phase::CheckingOut(checkout),
            ..
        }) = &mut self.rewind
        else {
            return Some(event);
        };
        let thread_id = *thread_id;
        let target = match &event {
            AppServerEvent::ServerNotification(notification) => {
                let ServerNotificationThreadTarget::Thread(target) =
                    server_notification_thread_target(notification)
                else {
                    return Some(event);
                };
                if target == thread_id
                    && matches!(notification.as_ref(), ServerNotification::ThreadReverted(_))
                {
                    checkout.observed_cutover = true;
                    return Some(event);
                }
                Some(target)
            }
            AppServerEvent::ServerRequest(request) => server_request_thread_id(request),
            _ => None,
        };
        if checkout.observed_cutover && target == Some(thread_id) {
            checkout.deferred.push(event);
            None
        } else {
            Some(event)
        }
    }

    pub(in crate::app) async fn resume_rewind_events(
        &mut self,
        server: &AppServerSession,
        events: Vec<AppServerEvent>,
    ) {
        for event in events {
            Box::pin(self.handle_app_server_event(server, event)).await;
        }
    }
}
