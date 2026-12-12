//! Load bounded history pages into the transcript before updating its owned or inline viewport.

use std::collections::HashSet;
use std::ops::Range;

use super::transcript_splice::TranscriptSplice;
mod failed_turns;
mod recall;

use super::*;
use crate::app_server_session::HISTORY_ITEM_PAGE_LIMIT;
use crate::app_server_session::HistoryContent;
use crate::app_server_session::HistoryCursor;
use crate::app_server_session::HistoryPage;
use crate::app_server_session::HistoryResponse;
use crate::history_cell::UserHistoryCell;
use crate::history_cell::is_session_history_prefix_cell;
use crate::pager_overlay::TranscriptHistoryState;
use crate::thread_transcript::RawReasoningVisibility;

#[path = "history_completion.rs"]
mod completion;

#[derive(Clone, Debug)]
pub(crate) struct HistoryPageOwner {
    backend: crate::backend_id::BackendId,
    epoch: super::thread_events::ConnectionEpoch,
    store: std::sync::Weak<Mutex<ThreadEventStore>>,
}

#[derive(Debug)]
pub(super) struct DeferredHistoryPage {
    owner: HistoryPageOwner,
    cursor: HistoryCursor,
    result: Result<HistoryResponse, String>,
}

impl App {
    /// A page belongs to the backend and attachment that requested it, not whichever view is selected.
    pub(crate) fn history_page_owner(
        &self,
        app_server: &AppServerSession,
        thread_id: ThreadId,
    ) -> Option<HistoryPageOwner> {
        let channel = self.thread_event_channels.get(&thread_id)?;
        let backend_id = app_server.backend_id();
        if channel.backend_id.is_some_and(|owner| owner != backend_id) {
            return None;
        }
        Some(HistoryPageOwner {
            backend: backend_id,
            epoch: self.reconnect.connection_epoch,
            store: Arc::downgrade(&channel.store),
        })
    }

    pub(super) fn resume_visible_history(
        &self,
        app_server: &AppServerSession,
        thread_id: ThreadId,
    ) {
        self.resume_history_for_thread(app_server, thread_id);
        if let Some(peer) = self
            .active_side_parent_thread_id()
            .or_else(|| self.side_thread_for_parent(thread_id))
            .filter(|peer| *peer != thread_id)
        {
            self.resume_history_for_thread(app_server, peer);
        }
    }

    fn resume_history_for_thread(&self, app_server: &AppServerSession, thread_id: ThreadId) {
        let Some(owner) = self.history_page_owner(app_server, thread_id) else {
            return;
        };
        let Some(store) = owner.store.upgrade() else {
            return;
        };
        let app_events = self.app_event_tx.clone();
        tokio::spawn(async move {
            let page = store.lock().await.deferred_history_page.take();
            if let Some(DeferredHistoryPage {
                owner,
                cursor,
                result,
            }) = page
            {
                app_events.send(AppEvent::OlderThreadHistoryLoaded {
                    thread_id,
                    cursor,
                    owner,
                    result,
                });
            }
        });
    }

    pub(super) fn fail_older_history_page(&mut self, tui: &tui::Tui, thread_id: ThreadId) {
        if self.chat_widget.thread_id() == Some(thread_id) {
            self.chat_widget.arm_prompt_recall(false);
            self.transcript_view.history = TranscriptHistoryState::Failed;
            if let Some(Overlay::Transcript(overlay)) = self.overlay.as_mut() {
                overlay.set_history_state(TranscriptHistoryState::Failed);
            }
        } else if let Some(pane) = self.side_companions.get_mut(&thread_id) {
            pane.view.history = TranscriptHistoryState::Failed;
        }
        tui.frame_requester().schedule_frame();
    }

    /// Start one bounded page request shared by scrollback refill and the transcript overlay.
    pub(crate) fn request_older_history_page(
        &self,
        app_server: &mut AppServerSession,
        thread_id: ThreadId,
    ) -> bool {
        let Some(owner) = self.history_page_owner(app_server, thread_id) else {
            return false;
        };
        let Some(cursor) = app_server.begin_older_history_page(thread_id) else {
            return false;
        };
        tracing::debug!(
            %thread_id,
            ?cursor,
            overlay = self.overlay.is_some(),
            "loading older transcript history page"
        );
        let request_id = app_server.next_request_id();
        let request_handle = app_server.request_handle();
        let app_event_tx = self.app_event_tx.clone();
        tokio::spawn(async move {
            let result = cursor
                .load(
                    &request_handle,
                    request_id,
                    thread_id,
                    HISTORY_ITEM_PAGE_LIMIT,
                )
                .await
                .map_err(|err| err.to_string());
            app_event_tx.send(AppEvent::OlderThreadHistoryLoaded {
                thread_id,
                cursor,
                owner,
                result,
            });
        });
        true
    }

    pub(super) async fn handle_older_history_page(
        &mut self,
        tui: &mut tui::Tui,
        app_server: &mut AppServerSession,
        thread_id: ThreadId,
        cursor: &HistoryCursor,
        owner: &HistoryPageOwner,
        result: Result<HistoryResponse, String>,
    ) -> Result<()> {
        let Some(store) = owner.store.upgrade() else {
            return Ok(());
        };
        if owner.backend != app_server.backend_id() {
            // The other backend still owns its pagination cursor. Leave the receipt
            // for that attachment's replay without consulting the visible session.
            let mut source = store.lock().await;
            if source.connection_epoch == owner.epoch
                && source
                    .session
                    .as_ref()
                    .is_some_and(|session| session.thread_id == thread_id)
            {
                source.deferred_history_page = Some(DeferredHistoryPage {
                    owner: owner.clone(),
                    cursor: cursor.clone(),
                    result,
                });
            }
            return Ok(());
        }
        let Some(current) = self.history_page_owner(app_server, thread_id) else {
            return Ok(());
        };
        if owner.backend != current.backend
            || owner.epoch != current.epoch
            || !owner.store.ptr_eq(&current.store)
            || !app_server.is_older_history_page_pending(thread_id, cursor)
        {
            return Ok(());
        }
        let parked = self.chat_widget.thread_id() != Some(thread_id);
        if !parked && self.awaiting_side_replay(tui) {
            store.lock().await.deferred_history_page = Some(DeferredHistoryPage {
                owner: owner.clone(),
                cursor: cursor.clone(),
                result,
            });
            return Ok(());
        }
        if (parked && !self.side_companions.contains_key(&thread_id))
            || (!parked && tui.is_owned_screen() && !self.scrollback_has_older_history)
        {
            app_server.cancel_older_history_page(thread_id, cursor);
            return Ok(());
        }
        let page = match result {
            Ok(page) => page,
            Err(err) => {
                app_server.cancel_older_history_page(thread_id, cursor);
                self.fail_older_history_page(tui, thread_id);
                return Err(color_eyre::eyre::eyre!(err));
            }
        };
        let (cwd, mut turns) = {
            let store = store.lock().await;
            (
                store
                    .session
                    .as_ref()
                    .map(|session| session.cwd.to_path_buf())
                    .unwrap_or_else(|| self.config.cwd.to_path_buf()),
                store.turns.clone(),
            )
        };
        let items = match app_server
            .apply_older_history_page(thread_id, cursor, page, &mut turns)
            .await
        {
            Ok(items) => items,
            Err(error) => {
                app_server.cancel_older_history_page(thread_id, cursor);
                self.fail_older_history_page(tui, thread_id);
                return Err(error);
            }
        };
        let hidden_item_ids = hidden_review_item_ids(&turns);
        let visibility = if self.config.show_raw_agent_reasoning {
            RawReasoningVisibility::Visible
        } else {
            RawReasoningVisibility::Hidden
        };
        let width = tui.terminal.last_known_screen_size.width;
        self.remove_hidden_review_cells(tui, &hidden_item_ids, thread_id);
        if !parked {
            self.advance_prompt_recall(app_server, &items, &hidden_item_ids);
        }
        let mut cells = self.project_older_history_cells(
            tui,
            items,
            &turns,
            &hidden_item_ids,
            thread_id,
            &cwd,
            visibility,
        );
        if let Some(clocks) = app_server.user_prompt_clocks(thread_id) {
            clocks.stamp(&mut cells);
        }
        if parked && self.side_companions.contains_key(&thread_id) {
            let index = history_prefix_len(&self.side_companions[&thread_id].cells);
            let inserted = index..index + cells.len();
            self.commit_transcript_splice(
                tui,
                TranscriptSplice::Companion {
                    thread_id,
                    range: index..index,
                    cells,
                },
            );
            let pane = self
                .side_companions
                .get_mut(&thread_id)
                .expect("parked transcript retained");
            pane.view.history_loaded(&pane.cells, inserted);
            let has_older = app_server.has_older_history(thread_id);
            let continue_to_start = pane.view.history == TranscriptHistoryState::LoadingBeginning;
            pane.view.history = if has_older {
                TranscriptHistoryState::Partial
            } else {
                if continue_to_start {
                    if pane.view.is_select_mode() {
                        pane.view.complete_select_beginning(&pane.cells);
                    } else {
                        pane.view.jump_to_beginning(&pane.cells);
                    }
                }
                TranscriptHistoryState::Complete
            };
            merge_older_turns(&mut store.lock().await.turns, turns);
            if has_older
                && continue_to_start
                && self.request_older_history_page(app_server, thread_id)
                && let Some(pane) = self.side_companions.get_mut(&thread_id)
            {
                pane.view.history = TranscriptHistoryState::LoadingBeginning;
            }
            tui.frame_requester().schedule_frame();
            return Ok(());
        }
        let inserted = self.prepend_older_transcript_cells(cells);
        self.transcript_view
            .history_loaded(&self.transcript_cells, inserted.clone());
        if !inserted.is_empty() {
            self.join_older_activity_group(tui, inserted.end, &turns);
        }
        self.reconcile_prompt_order(tui);
        merge_older_turns(&mut store.lock().await.turns, turns);
        self.scrollback_has_older_history = app_server.has_older_history(thread_id);
        if self.backtrack.overlay_preview_active
            && self.backtrack.nth_user_message == usize::MAX
            && !self.scrollback_has_older_history
        {
            self.cancel_transcript_browsing(tui);
            self.chat_widget.add_info_message(
                "No previous message to edit.".to_string(),
                /*hint*/ None,
            );
        }

        if tui.is_owned_screen() {
            self.finish_owned_history_page(tui, app_server, thread_id);
            return Ok(());
        }
        self.finish_inline_history_page(tui, app_server, thread_id, width);
        Ok(())
    }

    /// Remove prompts revealed as internal review input by an older page's review marker.
    fn remove_hidden_review_cells(
        &mut self,
        tui: &mut tui::Tui,
        hidden_item_ids: &HashSet<(&str, &str)>,
        thread_id: ThreadId,
    ) {
        if hidden_item_ids.is_empty() {
            return;
        }
        if self.chat_widget.thread_id() != Some(thread_id)
            && let Some(pane) = self.side_companions.get(&thread_id)
        {
            let indices = hidden_transcript_indices(&pane.cells, hidden_item_ids);
            for index in indices {
                self.commit_transcript_splice(
                    tui,
                    TranscriptSplice::Companion {
                        thread_id,
                        range: index..index + 1,
                        cells: Vec::new(),
                    },
                );
            }
            if let Some(pane) = self.side_companions.get_mut(&thread_id) {
                pane.view.restart_search();
            }
            return;
        }
        let indices = hidden_transcript_indices(&self.transcript_cells, hidden_item_ids);
        if indices.is_empty() {
            return;
        }
        if self.backtrack.overlay_preview_active {
            let selected_index = crate::app_backtrack::nth_user_position(
                &self.transcript_cells,
                self.backtrack.nth_user_message,
            );
            if selected_index.is_some_and(|selected| indices.contains(&selected)) {
                self.cancel_transcript_browsing(tui);
            } else {
                let removed_visible_users = indices
                    .iter()
                    .filter(|&&index| {
                        selected_index.is_some_and(|selected| index < selected)
                            && crate::app_backtrack::user_count(std::slice::from_ref(
                                &self.transcript_cells[index],
                            )) != 0
                    })
                    .count();
                self.backtrack.nth_user_message = self
                    .backtrack
                    .nth_user_message
                    .saturating_sub(removed_visible_users);
            }
        }
        for index in indices {
            self.commit_transcript_splice(
                tui,
                TranscriptSplice::Members {
                    range: index..index + 1,
                    cells: Vec::new(),
                    retained: Vec::new(),
                },
            );
        }
        self.code_mode_transcript.retain(&self.transcript_cells);
        self.native_history.retain(&self.transcript_cells);
        self.transcript_view.restart_search();
        self.transcript_view
            .history_loaded(&self.transcript_cells, 0..0);
        if let Some(Overlay::Transcript(overlay)) = self.overlay.as_mut() {
            overlay.replace_cells(self.transcript_cells.clone());
        }
    }

    fn history_projection_view(
        &mut self,
        parked: Option<ThreadId>,
    ) -> &mut crate::transcript_view::TranscriptView {
        if let Some(pane) = parked.and_then(|id| self.side_companions.get_mut(&id)) {
            &mut pane.view
        } else {
            &mut self.transcript_view
        }
    }

    /// Project terminal witnesses with their turn, including still-unloaded failures.
    #[expect(
        clippy::too_many_arguments,
        reason = "retain the page's native projection inputs while scoped hydration updates the existing reading view"
    )]
    fn project_older_history_cells(
        &mut self,
        tui: &mut tui::Tui,
        content: HistoryContent,
        turns: &[Turn],
        hidden_item_ids: &HashSet<(&str, &str)>,
        thread_id: ThreadId,
        cwd: &std::path::Path,
        visibility: RawReasoningVisibility,
    ) -> Vec<Arc<dyn HistoryCell>> {
        let parked = (self.chat_widget.thread_id() != Some(thread_id)
            && self.side_companions.contains_key(&thread_id))
        .then_some(thread_id);
        for turn in turns {
            if let Some(id) = crate::transcript_view::dialogue::final_response(turn) {
                self.history_projection_view(parked)
                    .record_final_response(id.to_string());
            }
        }
        let items = match content {
            HistoryPage::Items(items) => items,
            HistoryPage::Turns(turns) => {
                // Item exhaustion does not imply turn exhaustion. Only this admitted prefix
                // belongs here; reseating all known failures would move newer boundaries.
                let mut cells = turns
                    .iter()
                    .filter_map(history_cell::FailedTurnCell::from_turn)
                    .map(|failure| Arc::new(failure) as Arc<dyn HistoryCell>)
                    .collect::<Vec<_>>();
                if parked.is_none() {
                    self.reseat_history_failures(tui, &mut cells);
                }
                return cells;
            }
        };
        for entry in &items {
            let item = &entry.item;
            match item.payload.native_item() {
                ThreadItemPayload::ToolOutputTokens {
                    id,
                    call_id,
                    tokens,
                } => {
                    self.history_projection_view(parked)
                        .record_tool_output_tokens(id.clone(), call_id.clone(), *tokens);
                }
                ThreadItemPayload::ToolInput(input) => {
                    self.repair_question_history(tui, thread_id, input);
                    self.history_projection_view(parked)
                        .record_tool_input(input.clone());
                }
                ThreadItemPayload::StepAdmission(_) => {
                    self.history_projection_view(parked)
                        .record_step_admission(item.clone());
                }
                _ => {}
            }
        }
        let mut cells = Vec::new();
        for (range, completed_turn) in completion::group_turn_items(&items, turns) {
            // Internal prompts stay invisible, but still separate adjacent tool groups.
            for visible in items[range].split(|item| hidden_item_ids.contains(&item.key())) {
                let projected = crate::thread_transcript::project_items(
                    Some(thread_id),
                    cwd,
                    visible
                        .iter()
                        .map(|entry| (Some(entry.turn_id.as_str()), entry.item.clone())),
                    visibility,
                    Some(&self.config),
                    &|thread| self.chat_widget.collab_agent_metadata(thread),
                    if self.app_server_target.uses_remote_workspace() {
                        history_cell::ImagePathOrigin::Remote
                    } else {
                        history_cell::ImagePathOrigin::Local
                    },
                );
                for cell in projected {
                    if parked.is_none()
                        && (cell.as_any().is::<history_cell::CodeModeWaitCell>()
                            || cell
                                .as_any()
                                .downcast_ref::<history_cell::CodeModeCell>()
                                .is_some_and(|block| block.owner().is_some()))
                    {
                        self.admit_code_mode_page_cell(tui, cell, &mut cells);
                    } else {
                        cells.push(cell);
                    }
                }
            }
            if let Some(turn) = completed_turn {
                if turn.status == TurnStatus::Interrupted
                    && !self.side_threads.contains_key(&thread_id)
                {
                    cells.push(Arc::new(history_cell::InterruptionNotice));
                }

                if let Some(failure) = history_cell::FailedTurnCell::from_turn(turn) {
                    cells.push(Arc::new(failure));
                } else if turn.status == TurnStatus::Completed {
                    let completion = if let Some(pane) =
                        parked.and_then(|id| self.side_companions.get_mut(&id))
                    {
                        history_cell::FinalMessageSeparator::from_turn_once(
                            turn,
                            &mut pane.display.rendered_completion_turn_ids,
                            None,
                            None,
                        )
                    } else {
                        self.chat_widget
                            .completion_cell(turn, Some(ReplayKind::ResumeInitialMessages))
                    };
                    if let Some(completion) = completion {
                        cells.push(Arc::new(completion));
                    }
                }
            }
        }
        let retained = parked
            .and_then(|id| {
                self.side_companions
                    .get(&id)
                    .map(|pane| pane.cells.as_slice())
            })
            .unwrap_or(&self.transcript_cells);
        cells.retain(|cell| {
            let Some(thought) = cell.as_any().downcast_ref::<history_cell::ThoughtCell>() else {
                return true;
            };
            !retained.iter().any(|cell| {
                cell.as_any()
                    .downcast_ref::<history_cell::ThoughtCell>()
                    .is_some_and(|existing| existing.id == thought.id)
            })
        });
        if parked.is_none() {
            self.reseat_history_failures(tui, &mut cells);
        }
        self.history_projection_view(parked)
            .seat_thoughts(&mut cells);
        cells
    }

    /// Insert each page once, keeping session headers and any backtrack selection in place.
    fn prepend_older_transcript_cells(&mut self, cells: Vec<Arc<dyn HistoryCell>>) -> Range<usize> {
        if self.backtrack.overlay_preview_active {
            let added_prompts = crate::app_backtrack::user_count(&cells);
            self.backtrack.nth_user_message = if self.backtrack.nth_user_message == usize::MAX {
                added_prompts.checked_sub(1).unwrap_or(usize::MAX)
            } else {
                self.backtrack
                    .nth_user_message
                    .saturating_add(added_prompts)
            };
        }
        let index = if let Some(Overlay::Transcript(overlay)) = self.overlay.as_mut() {
            overlay.prepend(cells.clone())
        } else {
            history_prefix_len(&self.transcript_cells)
        };
        let inserted = index..index + cells.len();
        self.transcript_cells.splice(index..index, cells);
        inserted
    }

    /// Continue explicit history traversal without rewriting native scrollback.
    fn finish_owned_history_page(
        &mut self,
        tui: &mut tui::Tui,
        app_server: &mut AppServerSession,
        thread_id: ThreadId,
    ) {
        let previous = self.transcript_view.history;
        self.transcript_view.history = if self.scrollback_has_older_history {
            TranscriptHistoryState::Partial
        } else {
            TranscriptHistoryState::Complete
        };
        let continue_to_start = previous == TranscriptHistoryState::LoadingBeginning;
        if continue_to_start && !self.scrollback_has_older_history {
            if self.transcript_view.is_select_mode() {
                self.transcript_view
                    .complete_select_beginning(&self.transcript_cells);
            } else {
                self.transcript_view
                    .jump_to_beginning(&self.transcript_cells);
            }
        }
        if self.scrollback_has_older_history
            && (continue_to_start
                || self.chat_widget.awaiting_prompt()
                || self.browsing_needs_history()
                || self.transcript_needs_history())
            && self.request_older_history_page(app_server, thread_id)
        {
            self.transcript_view.history = if continue_to_start {
                TranscriptHistoryState::LoadingBeginning
            } else {
                TranscriptHistoryState::LoadingOlder
            };
        }
        if self.backtrack.overlay_preview_active {
            self.apply_backtrack_selection_internal(self.backtrack.nth_user_message);
        }
        tui.frame_requester().schedule_frame();
    }

    /// Preserve the legacy overlay and inline scrollback refill behavior.
    fn finish_inline_history_page(
        &mut self,
        tui: &mut tui::Tui,
        app_server: &mut AppServerSession,
        thread_id: ThreadId,
        width: u16,
    ) {
        let mut continue_to_start = false;
        if let Some(Overlay::Transcript(overlay)) = self.overlay.as_mut() {
            let previous_state = overlay.set_history_state(if self.scrollback_has_older_history {
                TranscriptHistoryState::Partial
            } else {
                TranscriptHistoryState::Complete
            });
            continue_to_start = previous_state == TranscriptHistoryState::LoadingBeginning
                && self.scrollback_has_older_history;
        } else {
            let wrap_width = width.max(1);
            let rendered_rows = self
                .render_transcript_lines_for_reflow(wrap_width)
                .lines
                .len();
            self.schedule_immediate_resize_reflow(tui);
            if self.scrollback_history_needs_top_up(rendered_rows)
                && self.request_older_history_page(app_server, thread_id)
            {
                return;
            }
        }
        if continue_to_start
            && self.request_older_history_page(app_server, thread_id)
            && let Some(Overlay::Transcript(overlay)) = self.overlay.as_mut()
        {
            overlay.set_history_state(TranscriptHistoryState::LoadingBeginning);
        }
        if self.backtrack.overlay_preview_active {
            self.apply_backtrack_selection_internal(self.backtrack.nth_user_message);
        }
        tui.frame_requester().schedule_frame();
    }
}

/// Classify internal review prompts across page boundaries before rendering any older items.
fn hidden_review_item_ids(turns: &[Turn]) -> HashSet<(&str, &str)> {
    let mut hidden = HashSet::new();
    let mut review_mode = false;
    for (index, turn) in turns.iter().enumerate() {
        let hidden_nested_review_turn = index
            .checked_sub(/*rhs*/ 1)
            .and_then(|previous| turns.get(previous))
            .is_some_and(|previous| {
                crate::app_backtrack::is_hidden_nested_review_turn(previous, turn)
            });
        for item in &turn.items {
            match &item.payload {
                ThreadItemPayload::EnteredReviewMode { .. } => review_mode = true,
                ThreadItemPayload::ExitedReviewMode { .. } => review_mode = false,
                ThreadItemPayload::UserMessage { .. }
                    if review_mode || hidden_nested_review_turn =>
                {
                    hidden.insert((turn.id.as_str(), item.id()));
                }
                _ => {}
            }
        }
    }
    hidden
}

fn history_prefix_len(cells: &[Arc<dyn HistoryCell>]) -> usize {
    cells
        .iter()
        .rposition(|cell| is_session_history_prefix_cell(cell.as_ref()))
        .map_or(/*default*/ 0, |index| index + 1)
}

/// Remove exact persisted occurrences, newest first so earlier splice positions stay valid.
fn hidden_transcript_indices(
    cells: &[Arc<dyn HistoryCell>],
    hidden_item_ids: &HashSet<(&str, &str)>,
) -> Vec<usize> {
    cells
        .iter()
        .enumerate()
        .rev()
        .filter_map(|(index, cell)| {
            let anchor = cell
                .as_any()
                .downcast_ref::<UserHistoryCell>()?
                .prompt_anchor()?;
            hidden_item_ids
                .contains(&(anchor.turn_id.as_str(), anchor.item_id.as_str()))
                .then_some(index)
        })
        .collect()
}

/// Preserve events received while the request was in flight and deduplicate overlapping pages.
fn merge_older_turns(current_turns: &mut Vec<Turn>, mut older_turns: Vec<Turn>) {
    older_turns.retain_mut(|turn| {
        let Some(current) = current_turns
            .iter_mut()
            .find(|current| current.id == turn.id)
        else {
            return true;
        };
        let items = std::mem::take(&mut turn.items)
            .into_iter()
            .filter(|item| !current.items.iter().any(|known| known.id() == item.id()))
            .collect::<Vec<_>>();
        if current.items_view == codex_app_server_protocol::TurnItemsView::NotLoaded {
            current.items_view = turn.items_view;
        }
        current.items.splice(0..0, items);
        false
    });
    current_turns.splice(0..0, older_turns);
}

#[cfg(test)]
#[path = "history_pagination_tests.rs"]
mod tests;
