//! Window-local browser history. An attachment request is not a visit until its transcript opens.

use super::App;
use super::AppServerSession;
use super::Result;
use super::agents_overview_backends::AgentsOverviewThread;
use super::turn_submissions::SelectionAfter;
use crate::backend_id::BackendId;
use crate::tui;
use codex_protocol::ThreadId;

// A pending open can outlive the removal of earlier entries. Positions stay
// ordered within a branch even when the visible indices shift.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct VisitId(u64);

struct Visit {
    id: VisitId,
    thread: AgentsOverviewThread,
    label: String,
}

#[derive(Default)]
pub(super) struct VisitHistory {
    entries: Vec<Visit>,
    cursor: usize,
}

impl VisitHistory {
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(super) fn thread_at(&self, index: usize) -> Option<AgentsOverviewThread> {
        self.entries.get(index).map(|visit| visit.thread)
    }

    pub(super) fn cursor(&self) -> Option<usize> {
        (!self.entries.is_empty()).then_some(self.cursor)
    }

    pub(super) fn label_at(&self, index: usize) -> Option<&str> {
        self.entries.get(index).map(|visit| visit.label.as_str())
    }

    fn record(&mut self, key: AgentsOverviewThread, label: String) {
        self.entries.truncate(self.cursor + 1);
        self.cursor = self.entries.len();
        let id = VisitId(self.entries.last().map_or(0, |visit| visit.id.0 + 1));
        self.entries.push(Visit {
            id,
            thread: key,
            label,
        });
    }

    fn index_at(&self, id: VisitId) -> Option<usize> {
        self.entries
            .partition_point(|visit| visit.id <= id)
            .checked_sub(1)
    }

    fn forget(&mut self, key: AgentsOverviewThread) -> bool {
        let Some(current) = self.entries.get(self.cursor).map(|visit| visit.id) else {
            return false;
        };
        let len = self.entries.len();
        self.entries.retain(|visit| visit.thread != key);
        if self.entries.len() == len {
            return false;
        }
        // Removing B from A → B → A must not leave a no-op Back button.
        self.entries.dedup_by_key(|visit| visit.thread);
        self.cursor = self.index_at(current).unwrap_or(0);
        true
    }
}

impl App {
    pub(super) fn forget_visits(&mut self, backend: BackendId, thread_id: ThreadId) {
        if self
            .visit_history
            .forget(AgentsOverviewThread { backend, thread_id })
        {
            self.chat_widget.request_redraw();
        }
    }

    pub(super) fn observe_displayed_visit(&mut self, backend: BackendId) -> bool {
        if self.chat_widget.is_subagent() || self.chat_widget.is_archived_view() {
            return false;
        }
        let Some(thread_id) = self.chat_widget.thread_id() else {
            return false;
        };
        let key = AgentsOverviewThread { backend, thread_id };
        if self.visit_history.thread_at(self.visit_history.cursor) == Some(key)
            || self.agents_overview.removed_threads.contains(&thread_id)
            || self.abandoned_side_threads.contains(&thread_id)
        {
            return false;
        }
        let label = self.visit_label(key);
        self.visit_history.record(key, label);
        true
    }

    pub(in crate::app) fn land_visit(&mut self, backend: BackendId, id: VisitId) {
        if let Some(index) = self.visit_history.index_at(id)
            && let Some(key) = self.visit_history.thread_at(index)
            && key.backend == backend
            && Some(key.thread_id) == self.chat_widget.thread_id()
        {
            self.visit_history.cursor = index;
            let label = self.visit_label(key);
            self.visit_history.entries[index].label = label;
        }
    }

    pub(super) async fn request_visit(
        &mut self,
        tui: &mut tui::Tui,
        server: &mut AppServerSession,
        index: usize,
    ) -> Result<()> {
        let Some(visit) = self.visit_history.entries.get(index) else {
            return Ok(());
        };
        let key = visit.thread;
        let id = visit.id;
        if self.visit_history.cursor() == Some(index)
            && key.backend == server.backend_id()
            && self.chat_widget.thread_id() == Some(key.thread_id)
        {
            return Ok(());
        }
        if key.backend != server.backend_id() {
            self.request_backend_open(key.backend, key.thread_id, Some(id));
        } else if self.chat_widget.thread_id() == Some(key.thread_id) {
            // A → B → A contains two distinct visits to the already displayed transcript.
            self.supersede_pending_navigation();
            self.land_visit(key.backend, id);
        } else if self.side_threads.contains_key(&key.thread_id)
            || self.active_side_parent_thread_id() == Some(key.thread_id)
            || self.primary_thread_id == Some(key.thread_id)
            || self
                .agent_navigation
                .descendant_roots
                .get(&key.thread_id)
                .is_some_and(|root| Some(*root) == self.primary_thread_id)
        {
            self.select_agent_thread_after(tui, server, key.thread_id, SelectionAfter::Visit(id))
                .await?;
        } else {
            self.select_agents_overview_thread_after(
                tui,
                server,
                key.thread_id,
                SelectionAfter::Visit(id),
            )
            .await?;
        }
        tui.frame_requester().schedule_frame();
        Ok(())
    }
}
