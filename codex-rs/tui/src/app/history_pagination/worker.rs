//! Borrow immutable turns while reducing the page. Live notifications keep their own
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

/// Only a complete page owns turn boundaries, failures and activity groups.
pub(super) enum Coverage {
    Work(Arc<Vec<Turn>>),
    Dialogue { more: bool },
}

pub(crate) struct PreparedPage {
    source: Weak<Vec<Turn>>,
    cwd: PathBuf,
    raw_reasoning: bool,
    turns: Vec<Turn>,
    route: Route,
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

/// Read through the full ticket to start, then through the view's independent
/// continuation. The full ticket still guards attachment replacement.
enum Route {
    Full,
    Fallback,
    Dialogue(Option<super::PageTicket>),
}

impl HistoryPageOwner {
    async fn prepare(
        &self,
        handle: &AppServerRequestHandle,
        thread_id: ThreadId,
        cursor: &HistoryCursor,
        projector: Projector,
        prefix: Arc<Vec<Turn>>,
        response: impl Future<Output = Result<(Route, HistoryResponse)>>,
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
        let (route, mut response) = response.await?;
        let (mut turns, response, retained, prefix) = tokio::task::spawn_blocking(move || {
            let turns = super::window::begin(&prefix, &retained, &mut response);
            (turns, response, retained, prefix)
        })
        .await?;
        let ticket = match &route {
            Route::Dialogue(Some(prior)) => prior,
            _ => &self.ticket,
        };
        let (page, advance) = ticket
            .prepare(handle, thread_id, cursor, response, &mut turns)
            .await?;
        Ok(tokio::task::spawn_blocking(move || {
            let window = super::window::Window {
                heads: &turns,
                prefix: &prefix,
                tail: &retained,
            };
            let mut projection = projector.project(thread_id, &cwd, window, page);
            projection.stamp(&advance);
            Box::new(PreparedPage {
                source,
                cwd,
                raw_reasoning: projector.config.show_raw_agent_reasoning,
                turns,
                route,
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
        let view = &self.transcript_view;
        let sparse = self.chat_widget.thread_id() == Some(thread_id)
            && self.wants_dialogue_history()
            && matches!(cursor, HistoryCursor::Items(_));
        let (prefix, previous) = if sparse {
            view.extension.read()
        } else {
            (Arc::default(), None)
        };
        let actual = previous
            .as_ref()
            .and_then(PageAdvance::older_candidates)
            .unwrap_or_else(|| cursor.clone());
        tokio::spawn(async move {
            let response = async {
                if sparse {
                    match actual
                        .dialogue_page(&handle, request_id.clone(), thread_id)
                        .await
                    {
                        Ok(page) => {
                            return Ok((
                                Route::Dialogue(previous.as_ref().map(PageAdvance::ticket)),
                                page,
                            ));
                        }
                        // A pre-projection peer cannot decode the tagged cursor.
                        Err(codex_app_server_client::TypedRequestError::Server {
                            source, ..
                        }) if previous.is_none() && matches!(source.code, -32602 | -32600) => {}
                        Err(err) => return Err(err.into()),
                    }
                }
                let page = actual
                    .load(&handle, request_id, thread_id, HISTORY_ITEM_PAGE_LIMIT)
                    .await?;
                Ok((if sparse { Route::Fallback } else { Route::Full }, page))
            };
            let result = owner
                .prepare(&handle, thread_id, &actual, projector, prefix, response)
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
        &mut self,
        server: &mut AppServerSession,
        thread_id: ThreadId,
        store: &mut super::ThreadEventStore,
        page: PreparedPage,
    ) -> Option<(Coverage, Projection)> {
        if !page.source.ptr_eq(&Arc::downgrade(&store.turns))
            || page.cwd != page_cwd(store, &self.config)
            || page.raw_reasoning != self.config.show_raw_agent_reasoning
        {
            tokio::task::spawn_blocking(move || drop(page));
            return None;
        }
        match page.route {
            Route::Dialogue(prior) => {
                if self.chat_widget.thread_id() != Some(thread_id) || !self.wants_dialogue_history()
                {
                    return None;
                }
                let more = page.advance.has_candidates();
                let turns = self.transcript_view.extension.advance(
                    prior.as_ref(),
                    page.advance,
                    page.source,
                )?;
                super::window::commit(turns, page.turns);
                return Some((Coverage::Dialogue { more }, page.projection));
            }
            _ if self.chat_widget.thread_id() == Some(thread_id)
                && self.transcript_view.extension.has_older().is_some() =>
            {
                return None;
            }
            Route::Fallback if self.chat_widget.thread_id() == Some(thread_id) => {
                self.transcript_view.extension =
                    crate::transcript_view::dialogue::Extension::FullOnly;
            }
            Route::Full | Route::Fallback => {}
        }
        super::window::commit(&mut store.turns, page.turns);
        let previous = page.advance.publish(server, thread_id);
        tokio::task::spawn_blocking(move || drop(previous));
        Some((Coverage::Work(Arc::clone(&store.turns)), page.projection))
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
                Arc::default(),
                async {
                    response
                        .map(|page| (Route::Full, page))
                        .map_err(|error| eyre!(error))
                },
            )
            .await
            .map_err(|error| error.to_string());
        self.commit_older_history_page(tui, server, thread_id, cursor, owner, result)
            .await
    }
}
