//! Page work owns no UI state. A snapshot shares the attached turns only
//! long enough to copy them off-thread. Live notifications keep their own
//! buffer; replacing or editing the retained turns invalidates publication.

use super::App;
use super::AppEvent;
use super::AppServerSession;
use super::HistoryCursor;
use super::HistoryPageOwner;
use super::projection::Projection;
use super::projection::Projector;
use crate::app_server_session::HISTORY_ITEM_PAGE_LIMIT;
use crate::app_server_session::HistoryResponse;
use crate::app_server_session::history_job::PageAdvance;
use codex_app_server_client::AppServerRequestHandle;
use codex_app_server_protocol::Turn;
use codex_protocol::ThreadId;
use color_eyre::eyre::Result;
use color_eyre::eyre::eyre;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Weak;

pub(crate) struct PreparedPage {
    source: Weak<Vec<Turn>>,
    cwd: PathBuf,
    raw_reasoning: bool,
    turns: Arc<Vec<Turn>>,
    advance: PageAdvance,
    projection: Projection,
}

impl std::fmt::Debug for PreparedPage {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PreparedPage")
            .field("turns", &self.turns.len())
            .finish_non_exhaustive()
    }
}

fn page_cwd(
    store: &super::ThreadEventStore,
    config: &crate::legacy_core::config::Config,
) -> PathBuf {
    store.session.as_ref().map_or_else(
        || config.cwd.to_path_buf(),
        |session| session.cwd.to_path_buf(),
    )
}

impl HistoryPageOwner {
    async fn prepare(
        &self,
        handle: &AppServerRequestHandle,
        thread_id: ThreadId,
        cursor: &HistoryCursor,
        projector: Projector,
        response: impl Future<Output = Result<HistoryResponse>>,
    ) -> Result<Box<PreparedPage>> {
        let (retained, cwd) = {
            let store = self
                .store
                .upgrade()
                .ok_or_else(|| eyre!("history attachment closed"))?;
            let store = store.lock().await;
            (
                Arc::clone(&store.turns),
                page_cwd(&store, &projector.config),
            )
        };
        let source = Arc::downgrade(&retained);
        let copy = tokio::task::spawn_blocking(move || retained.as_ref().clone());
        let (mut turns, response) = tokio::try_join!(async { Ok(copy.await?) }, response)?;
        let (page, advance) = self
            .ticket
            .prepare(handle, thread_id, cursor, response, &mut turns)
            .await?;
        Ok(tokio::task::spawn_blocking(move || {
            let mut projection = projector.project(thread_id, &cwd, &turns, page);
            projection.stamp(&advance);
            Box::new(PreparedPage {
                source,
                cwd,
                raw_reasoning: projector.config.show_raw_agent_reasoning,
                turns: Arc::new(turns),
                advance,
                projection,
            })
        })
        .await?)
    }
}

pub(super) fn discard(result: Result<Box<PreparedPage>, String>) {
    if let Ok(page) = result {
        tokio::task::spawn_blocking(move || drop(page));
    }
}

impl App {
    pub(super) fn history_store(
        &self,
        server: &AppServerSession,
        thread_id: ThreadId,
    ) -> Option<&Arc<super::Mutex<super::ThreadEventStore>>> {
        let channel = self.thread_event_channels.get(&thread_id)?;
        channel
            .backend_id
            .is_none_or(|owner| owner == server.backend_id())
            .then_some(&channel.store)
    }

    pub(super) fn spawn_history_page(
        &self,
        server: &mut AppServerSession,
        thread_id: ThreadId,
        cursor: HistoryCursor,
        owner: HistoryPageOwner,
    ) {
        let request_id = server.next_request_id();
        let handle = server.request_handle();
        let events = self.app_event_tx.clone();
        let projector = Projector::capture(self);
        tokio::spawn(async move {
            let response = async {
                Ok(cursor
                    .load(&handle, request_id, thread_id, HISTORY_ITEM_PAGE_LIMIT)
                    .await?)
            };
            let result = owner
                .prepare(&handle, thread_id, &cursor, projector, response)
                .await
                .map_err(|error| error.to_string());
            events.send(AppEvent::OlderThreadHistoryLoaded {
                thread_id,
                cursor,
                owner,
                result,
            });
        });
    }

    pub(super) fn publish_history_page(
        &self,
        server: &mut AppServerSession,
        thread_id: ThreadId,
        store: &mut super::ThreadEventStore,
        page: PreparedPage,
    ) -> Option<(Arc<Vec<Turn>>, Projection)> {
        if !page.source.ptr_eq(&Arc::downgrade(&store.turns))
            || page.cwd != page_cwd(store, &self.config)
            || page.raw_reasoning != self.config.show_raw_agent_reasoning
        {
            tokio::task::spawn_blocking(move || drop(page));
            return None;
        }
        let old = std::mem::replace(&mut store.turns, Arc::clone(&page.turns));
        let previous = page.advance.publish(server, thread_id);
        // A retired window can own megabytes of tool results. Drop it off the dispatcher too.
        tokio::task::spawn_blocking(move || drop((old, previous)));
        Some((page.turns, page.projection))
    }

    /// Inject a transport response into the same preparation and publication paths.
    #[cfg(test)]
    pub(in crate::app) async fn handle_older_history_page(
        &mut self,
        tui: &mut crate::tui::Tui,
        server: &mut AppServerSession,
        thread_id: ThreadId,
        cursor: &HistoryCursor,
        owner: &HistoryPageOwner,
        response: Result<HistoryResponse, String>,
    ) -> Result<()> {
        let result = owner
            .prepare(
                &server.request_handle(),
                thread_id,
                cursor,
                Projector::capture(self),
                async { response.map_err(|error| eyre!(error)) },
            )
            .await
            .map_err(|error| error.to_string());
        self.commit_older_history_page(tui, server, thread_id, cursor, owner, result)
            .await
    }
}
