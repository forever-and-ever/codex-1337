//! An older page advances its own cursor snapshot. Cancellation or replacement
//! invalidates the weak ticket even if a retry uses exactly the same cursor text.

use super::AppServerSession;
use super::HistoryContent;
use super::HistoryCursor;
use super::HistoryPage;
use super::HistoryResponse;
use super::Result;
use super::ThreadHistoryPagination;
use super::ThreadId;
use super::Turn;
use super::eyre;
use super::mark_loaded_interruptions;
use super::preparation;
use crate::app_server_session::session_preparation::RequestPolicy;
use crate::history_cell::HistoryCell;
use codex_app_server_client::AppServerRequestHandle;
use std::sync::Arc;
use std::sync::Weak;

#[derive(Clone, Debug)]
pub(crate) struct PageTicket(Weak<ThreadHistoryPagination>);

#[derive(Clone)]
pub(crate) struct PageAdvance(Arc<ThreadHistoryPagination>);

impl PageAdvance {
    pub(crate) fn ticket(&self) -> PageTicket {
        PageTicket(Arc::downgrade(&self.0))
    }

    pub(crate) fn has_candidates(&self) -> bool {
        self.0.next_item_cursor.is_some()
    }

    pub(crate) fn older_candidates(&self) -> Option<HistoryCursor> {
        self.0
            .next_item_cursor
            .as_ref()
            .map(|s| HistoryPage::Items(s.clone()))
    }
}

impl AppServerSession {
    pub(crate) fn page_ticket(&self, thread_id: ThreadId) -> Option<PageTicket> {
        let page = self.history_pagination.get(&thread_id)?;
        page.loading_older.then(|| PageTicket(Arc::downgrade(page)))
    }

    #[cfg(test)]
    pub(crate) async fn apply_older_history_page(
        &mut self,
        thread_id: ThreadId,
        cursor: &HistoryCursor,
        page: HistoryResponse,
        turns: &mut Vec<Turn>,
    ) -> Result<HistoryContent> {
        let Some(ticket) = self.page_ticket(thread_id) else {
            return Ok(HistoryPage::Items(Vec::new()));
        };
        if !self.is_older_history_page_pending(thread_id, cursor) {
            return Ok(HistoryPage::Items(Vec::new()));
        }
        let (admitted, advance) = ticket
            .prepare(&self.request_handle(), thread_id, cursor, page, turns)
            .await?;
        advance.publish(self, thread_id);
        Ok(admitted)
    }
}

impl PageTicket {
    pub(crate) fn matches(&self, current: &Self) -> bool {
        self.0.ptr_eq(&current.0)
    }

    pub(crate) fn is_live(&self) -> bool {
        self.0.strong_count() != 0
    }

    pub(crate) async fn prepare(
        &self,
        handle: &AppServerRequestHandle,
        thread_id: ThreadId,
        cursor: &HistoryCursor,
        page: HistoryResponse,
        turns: &mut Vec<Turn>,
    ) -> Result<(HistoryContent, PageAdvance)> {
        let mut state = self
            .0
            .upgrade()
            .ok_or_else(|| eyre!("history load superseded"))?;
        let snapshot = Arc::make_mut(&mut state);
        let admitted = match (cursor, page) {
            (HistoryPage::Items(_), HistoryPage::Items(page)) => HistoryPage::Items(
                preparation::merge_thread_item_page(
                    RequestPolicy::Unbounded,
                    handle,
                    thread_id,
                    page,
                    snapshot,
                    turns,
                )
                .await?,
            ),
            (HistoryPage::Turns(cursor), HistoryPage::Turns(page)) => HistoryPage::Turns(
                preparation::merge_thread_turn_page(cursor, page, snapshot, turns),
            ),
            _ => return Err(eyre!("history response does not match its cursor domain")),
        };
        mark_loaded_interruptions(turns, snapshot.next_item_cursor.as_deref());
        snapshot.loading_older = false;
        Ok((admitted, PageAdvance(state)))
    }
}

impl PageAdvance {
    pub(crate) fn stamp(&self, cells: &mut [Arc<dyn HistoryCell>]) {
        self.0.user_prompt_clocks.stamp(cells);
    }

    pub(crate) fn publish(
        self,
        server: &mut AppServerSession,
        thread_id: ThreadId,
    ) -> Option<Self> {
        server
            .history_pagination
            .insert(thread_id, self.0)
            .map(Self)
    }
}
