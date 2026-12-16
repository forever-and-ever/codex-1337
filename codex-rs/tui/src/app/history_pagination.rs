//! Load bounded history pages into the transcript before updating its owned or inline viewport.

use std::collections::HashSet;
use std::ops::Range;

use super::transcript_splice::TranscriptSplice;
mod failed_turns;
mod projection;
mod recall;
mod window;
mod worker;
pub(crate) use worker::PreparedPage;

use super::*;
use crate::app_server_session::HistoryCursor;
use crate::app_server_session::history_job::PageTicket;
use crate::history_cell::UserHistoryCell;
use crate::history_cell::is_session_history_prefix_cell;
use crate::pager_overlay::TranscriptHistoryState;

#[path = "history_completion.rs"]
mod completion;

#[derive(Clone, Debug)]
pub(crate) struct HistoryPageOwner {
    backend: crate::backend_id::BackendId,
    epoch: super::thread_events::ConnectionEpoch,
    store: std::sync::Weak<Mutex<ThreadEventStore>>,
    ticket: PageTicket,
}

#[derive(Debug)]
pub(super) struct DeferredHistoryPage {
    owner: HistoryPageOwner,
    cursor: HistoryCursor,
    result: Result<Box<PreparedPage>, String>,
}

impl App {
    /// A page belongs to the backend and attachment that requested it, not whichever view is selected.
    pub(crate) fn history_page_owner(
        &self,
        app_server: &AppServerSession,
        thread_id: ThreadId,
    ) -> Option<HistoryPageOwner> {
        Some(HistoryPageOwner {
            backend: app_server.backend_id(),
            epoch: self.reconnect.connection_epoch,
            store: Arc::downgrade(self.history_store(app_server, thread_id)?),
            ticket: app_server.page_ticket(thread_id)?,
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
        let Some(store) = self.history_store(app_server, thread_id).cloned() else {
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
                && owner.ticket.is_live()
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

    fn wants_dialogue_history(&self) -> bool {
        self.local_settings.transcript_mode.is_owned()
            && self.transcript_view.wants_dialogue_history()
            && !self.chat_widget.raw_output_mode()
            && !matches!(self.overlay, Some(Overlay::Transcript(_)))
    }

    pub(super) fn reconcile_history_lens(&mut self, tui: &mut tui::Tui, server: &AppServerSession) {
        if self.transcript_view.extension.has_older().is_some()
            && (!self.wants_dialogue_history() || self.transcript_view.stale_dialogue())
            && let Some(id) = self.chat_widget.thread_id()
        {
            self.withdraw_dialogue_history(tui, server, id);
        }
    }

    pub(super) fn withdraw_dialogue_history(
        &mut self,
        tui: &mut tui::Tui,
        server: &AppServerSession,
        id: ThreadId,
    ) {
        if self.transcript_view.extension.has_older().is_none() {
            return;
        }
        for range in self
            .transcript_view
            .withdraw_dialogue(&self.transcript_cells)
        {
            self.commit_transcript_splice(
                tui,
                TranscriptSplice::Members {
                    range,
                    cells: Vec::new(),
                    retained: Vec::new(),
                },
            );
        }
        self.transcript_view.finish_withdrawal();
        self.scrollback_has_older_history = server.has_older_history(id);
        if !self.scrollback_has_older_history {
            self.transcript_view.extension.cancel_seek();
            self.transcript_view.history = TranscriptHistoryState::Complete;
        } else if self.transcript_view.history != TranscriptHistoryState::LoadingBeginning {
            self.transcript_view.history = TranscriptHistoryState::Partial;
        }
    }

    /// Start one bounded page request shared by scrollback refill and the transcript overlay.
    pub(crate) fn request_older_history_page(
        &self,
        app_server: &mut AppServerSession,
        thread_id: ThreadId,
    ) -> bool {
        if self.chat_widget.thread_id() == Some(thread_id)
            && let Some(more) = self.transcript_view.extension.has_older()
            && (!more || !self.wants_dialogue_history() || self.transcript_view.stale_dialogue())
        {
            return false;
        }
        let Some(cursor) = app_server.begin_older_history_page(thread_id) else {
            return false;
        };
        let Some(owner) = self.history_page_owner(app_server, thread_id) else {
            app_server.cancel_older_history_page(thread_id, &cursor);
            return false;
        };
        tracing::debug!(
            %thread_id,
            ?cursor,
            overlay = self.overlay.is_some(),
            "loading older transcript history page"
        );
        self.spawn_history_page(app_server, thread_id, cursor, owner);
        true
    }

    pub(super) async fn commit_older_history_page(
        &mut self,
        tui: &mut tui::Tui,
        app_server: &mut AppServerSession,
        thread_id: ThreadId,
        cursor: &HistoryCursor,
        owner: &HistoryPageOwner,
        result: Result<Box<PreparedPage>, String>,
    ) -> Result<()> {
        let Some(store) = owner.store.upgrade() else {
            worker::discard(result);
            return Ok(());
        };
        if owner.backend != app_server.backend_id() {
            // The other backend still owns its pagination cursor. Leave the receipt
            // for that attachment's replay without consulting the visible session.
            let mut source = store.lock().await;
            if owner.ticket.is_live()
                && source.connection_epoch == owner.epoch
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
            } else {
                worker::discard(result);
            }
            return Ok(());
        }
        if !self
            .history_page_owner(app_server, thread_id)
            .is_some_and(|current| {
                owner.epoch == current.epoch
                    && owner.store.ptr_eq(&current.store)
                    && owner.ticket.matches(&current.ticket)
            })
            || !app_server.is_older_history_page_pending(thread_id, cursor)
        {
            worker::discard(result);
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
            worker::discard(result);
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
        let published = {
            let mut store = store.lock().await;
            self.publish_history_page(app_server, thread_id, &mut store, *page)
        };
        let Some((coverage, projection)) = published else {
            // Rebuild against a changed replay window, never resurrect discarded items.
            app_server.cancel_older_history_page(thread_id, cursor);
            if !parked {
                self.reconcile_history_lens(tui, app_server);
            }
            self.request_older_history_page(app_server, thread_id);
            tui.frame_requester().schedule_frame();
            return Ok(());
        };
        let (turns, more_items, more_history) = match &coverage {
            worker::Coverage::Work(turns) => (
                Some(turns.as_slice()),
                app_server.has_older_items(thread_id),
                app_server.has_older_history(thread_id),
            ),
            worker::Coverage::Dialogue { more } => {
                app_server.cancel_older_history_page(thread_id, cursor);
                (None, *more, *more)
            }
        };
        let width = tui.terminal.last_known_screen_size.width;
        let cells = self.seat_history_cells(tui, more_items, thread_id, turns, projection);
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
        self.transcript_view.extension.prepend(&cells);
        let inserted = self.prepend_older_transcript_cells(cells);
        self.transcript_view
            .rejoin_work(&self.transcript_cells, inserted.clone(), more_items);
        // A held dialogue viewport already contains these prompts. Do not
        // prepend them again while collecting the intervening work.
        if !self.transcript_view.holding_dialogue() {
            self.transcript_view
                .history_loaded(&self.transcript_cells, inserted.clone());
        }
        if let Some(turns) = turns {
            if !inserted.is_empty() {
                self.join_older_activity_group(tui, inserted.end, turns);
            }
            self.reconcile_prompt_order(tui);
        }

        self.scrollback_has_older_history = more_history;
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

#[cfg(test)]
#[path = "history_pagination_tests.rs"]
mod tests;
