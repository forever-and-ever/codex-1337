use crate::app::App;
use crate::app::agents_overview_backends::AgentsOverviewThread;
use crate::app::agents_overview_backends::InventoryError;
use crate::app::agents_overview_details::AgentsOverviewDetails;
use crate::app::agents_overview_details::preview_text;
use crate::app::agents_overview_discovery::is_overview_thread;
use crate::app::agents_overview_discovery::listed_threads;
use crate::app::agents_overview_discovery::matches_query;
use crate::app::agents_overview_view::AgentsOverviewGroup;
use crate::app::agents_overview_view::AgentsOverviewRow;
use crate::app::agents_overview_view::StopAvailability;
use crate::app::agents_overview_view::history_timestamp;
use crate::app_event::AppEvent;
use crate::app_server_session::AppServerSession;
use crate::backend_id::BackendId;
use codex_app_server_client::AppServerRequestHandle;
use codex_app_server_client::TypedRequestError;
use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::RequestId;
use codex_app_server_protocol::Thread;
use codex_app_server_protocol::ThreadListCwdFilter;
use codex_app_server_protocol::ThreadListParams;
use codex_app_server_protocol::ThreadListResponse;
use codex_app_server_protocol::ThreadSortKey;
use codex_app_server_protocol::ThreadStatus;
use codex_protocol::ThreadId;
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::PoisonError;
use std::time::Duration;
use tokio_util::task::AbortOnDropHandle;
use uuid::Uuid;

const PAGE_SIZE: u32 = 20;
const SEARCH_SCAN_PAGES: usize = 8;
const TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) const RECENT_HERE: u8 = 5;

struct Query {
    promote: bool,
    generation: Uuid,
    directory: Option<(BackendId, PathBuf)>,
    archived: bool,
    sort: ThreadSortKey,
    search: String,
}

#[derive(Clone, Copy, Debug, Default)]
pub(in crate::app) struct BrowserPageState {
    pub(in crate::app) loading: bool,
    pub(in crate::app) more: bool,
    pub(in crate::app) failed: bool,
}

pub(in crate::app) struct BrowserProjection {
    pub(in crate::app) page: BrowserPageState,
    pub(in crate::app) status: Vec<String>,
    pub(in crate::app) chronological: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Store {
    Indexed,
    Default,
}

#[derive(Clone, Debug, Default)]
enum Continuation {
    #[default]
    Start,
    More {
        cursor: String,
        store: Store,
        sort: ThreadSortKey,
    },
    End,
}

#[derive(Debug)]
pub(crate) struct BrowserBatch {
    rows: Vec<(ThreadId, Thread, bool)>,
    continuation: Continuation,
}

#[derive(Default)]
enum Fetch {
    #[default]
    Idle,
    Pending {
        request: Uuid,
        _task: AbortOnDropHandle<()>,
    },
    Paused,
    Failed(InventoryError),
}

#[derive(Default)]
struct Source {
    rows: HashMap<ThreadId, (Thread, bool)>,
    continuation: Continuation,
    fetch: Fetch,
}

#[derive(Clone, Copy)]
enum BrowseRead {
    Enter,
    More,
    Match,
}

impl Source {
    fn can_read(&self, read: BrowseRead, search: &str) -> bool {
        if matches!(self.fetch, Fetch::Pending { .. })
            || matches!(self.continuation, Continuation::End)
        {
            return false;
        }
        match read {
            BrowseRead::Enter => {
                matches!(self.continuation, Continuation::Start)
                    || matches!(self.fetch, Fetch::Paused)
            }
            BrowseRead::More => true,
            BrowseRead::Match => {
                !search.is_empty()
                    && matches!(self.fetch, Fetch::Idle)
                    && matches!(
                        self.continuation,
                        Continuation::More {
                            store: Store::Indexed,
                            ..
                        }
                    )
                    && !self
                        .rows
                        .values()
                        .any(|(thread, _)| matches_query(thread, search))
            }
        }
    }
}

#[derive(Default)]
pub(in crate::app) struct BrowserInventory {
    generation: Option<Uuid>,
    sources: BTreeMap<BackendId, Source>,
}

impl BrowserInventory {
    pub(in crate::app) fn pause(&mut self) {
        for source in self.sources.values_mut() {
            if matches!(source.fetch, Fetch::Pending { .. }) {
                source.fetch = Fetch::Paused;
            }
        }
    }
}

impl App {
    fn browser_query(&self) -> Option<Query> {
        let state = self
            .agents_overview
            .view_state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let browser = &state.browser;
        let live = !browser.archived;
        let directory = (live || browser.directory_only)
            .then(|| browser.directory.clone())
            .flatten();
        if live && directory.is_none() {
            return None;
        }
        Some(Query {
            promote: !browser.scoped(),
            generation: browser.generation,
            directory,
            archived: browser.archived,
            sort: if live {
                ThreadSortKey::RecencyAt
            } else {
                browser.sort
            },
            search: if browser.scoped() {
                state.search.to_lowercase()
            } else {
                String::new()
            },
        })
    }

    pub(in crate::app) fn refresh_browser_history(
        &mut self,
        server: &AppServerSession,
        more: bool,
    ) {
        self.read_browser_history(
            server,
            if more {
                BrowseRead::More
            } else {
                BrowseRead::Enter
            },
        );
    }

    pub(in crate::app) fn search_browser_history(&mut self, server: &AppServerSession) {
        self.read_browser_history(server, BrowseRead::Match);
    }

    fn read_browser_history(&mut self, server: &AppServerSession, read: BrowseRead) {
        let Some(query) = self.browser_query() else {
            self.agents_overview.browser_inventory = BrowserInventory::default();
            self.repaint_agents_overview();
            return;
        };
        let query = Arc::new(query);
        let active = server.backend_id();
        let backends = query.directory.as_ref().map_or_else(
            || {
                let primary = self.ssh_backends.primary_id();
                std::iter::once(active)
                    .chain(std::iter::once(primary).filter(|&backend| backend != active))
                    .chain(
                        self.ssh_backends
                            .iter()
                            .map(|(backend, _)| backend)
                            .filter(|&backend| backend != primary && backend != active),
                    )
                    .collect::<Vec<_>>()
            },
            |(backend, _)| vec![*backend],
        );
        let inventory = &mut self.agents_overview.browser_inventory;
        if inventory.generation != Some(query.generation) {
            *inventory = BrowserInventory {
                generation: Some(query.generation),
                sources: BTreeMap::new(),
            };
        }
        for backend in backends {
            let matches_host = self
                .ssh_backends
                .name(backend)
                .is_some_and(|name| format!("@{name}").to_lowercase().contains(&query.search));
            let search = if matches_host { "" } else { &query.search };
            let observer = if backend == active {
                None
            } else {
                self.agents_overview_observer(backend)
            };
            let source = self
                .agents_overview
                .browser_inventory
                .sources
                .entry(backend)
                .or_default();
            if !source.can_read(read, search) {
                continue;
            }
            if backend == active && self.reconnect.offline {
                source.fetch = Fetch::Failed(InventoryError::offline("connection unavailable"));
                continue;
            }
            if backend != active && observer.is_none() {
                source.fetch = Fetch::Failed(InventoryError::offline("host unavailable"));
                continue;
            }
            let continuation = source.continuation.clone();
            let request = Uuid::new_v4();
            let tx = self.app_event_tx.clone();
            let handle = server.request_handle();
            let query = Arc::clone(&query);
            let task = tokio::spawn(async move {
                if matches!(read, BrowseRead::Match) {
                    tokio::time::sleep(Duration::from_millis(180)).await;
                }
                let search = if matches_host { "" } else { &query.search };
                let result = if let Some(observer) = observer {
                    observer
                        .read(async |handle| read_page(handle, &query, search, continuation).await)
                        .await
                } else {
                    tokio::time::timeout(TIMEOUT, read_page(&handle, &query, search, continuation))
                        .await
                        .unwrap_or_else(|_| Err(InventoryError::offline("listing timed out")))
                };
                tx.send(AppEvent::ThreadBrowserPageLoaded {
                    generation: query.generation,
                    source: backend,
                    request,
                    result,
                });
            });
            source.fetch = Fetch::Pending {
                request,
                _task: AbortOnDropHandle::new(task),
            };
        }
        self.repaint_agents_overview();
    }

    pub(in crate::app) fn apply_thread_browser_page(
        &mut self,
        generation: Uuid,
        id: BackendId,
        request: Uuid,
        result: Result<BrowserBatch, InventoryError>,
    ) {
        if self
            .browser_query()
            .is_none_or(|query| query.generation != generation)
        {
            return;
        }
        let inventory = &mut self.agents_overview.browser_inventory;
        if inventory.generation != Some(generation) {
            return;
        }
        let Some(source) = inventory.sources.get_mut(&id) else {
            return;
        };
        if !matches!(source.fetch, Fetch::Pending { request: pending, .. } if request == pending) {
            return;
        }
        match result {
            Ok(batch) => {
                source.rows.extend(
                    batch
                        .rows
                        .into_iter()
                        .map(|(id, thread, unread)| (id, (thread, unread))),
                );
                source.continuation = batch.continuation;
                source.fetch = Fetch::Idle;
            }
            Err(error) => {
                tracing::warn!(backend = ?id, error = %error.diagnostic(), "could not browse thread history");
                source.fetch = Fetch::Failed(error);
            }
        }
        self.repaint_agents_overview();
    }

    pub(in crate::app) fn browser_inventory_thread(
        &self,
        key: AgentsOverviewThread,
    ) -> Option<&Thread> {
        let query = self.browser_query()?;
        let inventory = &self.agents_overview.browser_inventory;
        if inventory.generation != Some(query.generation) {
            return None;
        }
        inventory
            .sources
            .get(&key.backend)?
            .rows
            .get(&key.thread_id)
            .map(|(thread, _)| thread)
    }

    pub(in crate::app) fn update_browser_inventory_unread(
        &mut self,
        generation: Uuid,
        key: AgentsOverviewThread,
        unread: bool,
    ) {
        if self
            .browser_query()
            .is_none_or(|query| query.generation != generation)
        {
            return;
        }
        let inventory = &mut self.agents_overview.browser_inventory;
        if inventory.generation != Some(generation) {
            return;
        }
        if let Some(source) = inventory.sources.get_mut(&key.backend)
            && let Some((_, stored_unread)) = source.rows.get_mut(&key.thread_id)
        {
            *stored_unread = unread;
        }
        self.repaint_agents_overview();
    }

    pub(in crate::app) fn project_browser_inventory(
        &self,
        rows: &mut Vec<AgentsOverviewRow>,
    ) -> Option<BrowserProjection> {
        let query = self.browser_query()?;
        let live = !query.archived;
        if !live {
            rows.clear();
        }
        let mut page = BrowserPageState::default();
        let mut failed = BTreeMap::new();
        let inventory = &self.agents_overview.browser_inventory;
        if inventory.generation == Some(query.generation) {
            let owner = self.agents_overview_owner();
            let directory_receipt = query.directory.as_ref().map(|_| query.generation);
            let mut positions: HashMap<_, _> = rows
                .iter()
                .enumerate()
                .map(|(index, row)| (row.key, index))
                .collect();
            for (&backend, source) in &inventory.sources {
                let badge = self
                    .ssh_backends
                    .name(backend)
                    .map(|name| format!("@{name}"));
                let stale = if backend == owner {
                    self.reconnect.offline
                } else {
                    self.agents_overview_observer_stale(backend)
                };
                match &source.fetch {
                    Fetch::Pending { .. } => page.loading = true,
                    Fetch::Failed(error) => {
                        page.failed = true;
                        let label = badge.as_deref().unwrap_or("Local");
                        failed.entry(backend).or_insert_with(|| {
                            format!("{label}: {}", preview_text(error.diagnostic()))
                        });
                    }
                    Fetch::Idle | Fetch::Paused => {
                        page.more |= !matches!(source.continuation, Continuation::End);
                    }
                }
                for (&thread_id, (thread, unread)) in &source.rows {
                    let key = AgentsOverviewThread { backend, thread_id };
                    if (live && self.agents_overview_inventory_hidden(key))
                        || (!query.archived
                            && backend == owner
                            && self.agents_overview.removed_threads.contains(&thread_id))
                    {
                        continue;
                    }
                    if let Some(&index) = positions.get(&key) {
                        rows[index].directory_receipt = directory_receipt;
                        continue;
                    }
                    positions.insert(key, rows.len());
                    rows.push(AgentsOverviewRow {
                        key,
                        directory_receipt,
                        search_id: None,
                        details: AgentsOverviewDetails::default(),
                        group: AgentsOverviewGroup::for_thread(thread),
                        thread: thread.clone(),
                        badge: badge.clone(),
                        stale: stale || matches!(source.fetch, Fetch::Failed(_)),
                        stop: if live && self.agents_overview.backends.stopping(key) {
                            StopAvailability::Pending
                        } else if live
                            && backend == owner
                            && !stale
                            && matches!(thread.status, ThreadStatus::Active { .. })
                        {
                            StopAvailability::Ready
                        } else {
                            StopAvailability::Unavailable
                        },
                        is_current: backend == owner && self.primary_thread_id == Some(thread_id),
                        unread: *unread,
                        has_voice: false,
                    });
                }
            }
        }
        if !live {
            rows.sort_unstable_by(|left, right| {
                history_timestamp(&right.thread, query.sort)
                    .cmp(&history_timestamp(&left.thread, query.sort))
                    .then_with(|| right.thread.id.cmp(&left.thread.id))
                    .then_with(|| left.key.backend.cmp(&right.key.backend))
            });
        }
        Some(BrowserProjection {
            page,
            status: failed.into_values().collect(),
            chronological: !live,
        })
    }
}

async fn read_page(
    handle: &AppServerRequestHandle,
    query: &Query,
    search: &str,
    continuation: Continuation,
) -> Result<BrowserBatch, InventoryError> {
    let (mut cursor, mut store, mut sort) = match continuation {
        Continuation::Start => (None, Store::Indexed, query.sort),
        Continuation::More {
            cursor,
            store,
            sort,
        } => (Some(cursor), store, sort),
        Continuation::End => unreachable!("an exhausted inventory does not start a read"),
    };
    let mut rows = Vec::new();
    let mut seen_cursors = cursor.iter().cloned().collect::<HashSet<_>>();
    let mut remaining = usize::from(RECENT_HERE);
    for _ in 0..SEARCH_SCAN_PAGES {
        let mut page = loop {
            let limit = if query.promote {
                u32::try_from(remaining).expect("remaining slots fit in u8")
            } else if search.is_empty() || store == Store::Default {
                PAGE_SIZE
            } else {
                100
            };
            let page = handle
                .request_typed::<ThreadListResponse>(ClientRequest::ThreadList {
                    request_id: RequestId::String(Uuid::new_v4().to_string()),
                    params: ThreadListParams {
                        include_attached_threads: false,
                        current_account_only: true,
                        cursor: cursor.clone(),
                        limit: Some(limit),
                        included_thread_ids: None,
                        excluded_thread_ids: None,
                        sort_key: Some(sort),
                        sort_direction: None,
                        model_providers: Some(Vec::new()),
                        source_kinds: Some(crate::resume_source_kinds(true)),
                        originators: None,
                        archived: Some(query.archived),
                        section_id: None,
                        project_id: None,
                        cwd: query.directory.as_ref().map(|(_, path)| {
                            ThreadListCwdFilter::One(path.to_string_lossy().into_owned())
                        }),
                        use_state_db_only: store == Store::Indexed,
                        search_term: None,
                        parent_thread_id: None,
                        ancestor_thread_id: None,
                        attached_to_thread_id: None,
                    },
                })
                .await;
            if cursor.is_none()
                && sort == ThreadSortKey::RecencyAt
                && matches!(&page, Err(TypedRequestError::Server { source, .. })
                    if matches!(source.code, -32600 | -32602) && source.message.contains("recency_at"))
            {
                sort = ThreadSortKey::UpdatedAt;
                continue;
            }
            // Only the first page can choose a store. An opaque cursor belongs to
            // the listing that issued it, and a short final DB page is not an error.
            if !query.promote
                && cursor.is_none()
                && store == Store::Indexed
                && unusable_index(&page)
            {
                store = Store::Default;
                continue;
            }
            break page.map_err(|error| InventoryError::offline(error.to_string()))?;
        };
        cursor = page.next_cursor.take();
        if let Some(next) = &cursor
            && !seen_cursors.insert(next.clone())
        {
            return Err(InventoryError::offline(
                "server returned a repeated history cursor",
            ));
        }
        let raw = listed_threads(page).filter_map(|(thread, unread)| {
            let thread_id = ThreadId::from_string(&thread.id).ok()?;
            is_overview_thread(&thread).then_some((thread_id, thread, unread))
        });
        let start = rows.len();
        rows.extend(raw);
        if query.promote {
            remaining = remaining.saturating_sub(
                rows[start..]
                    .iter()
                    .filter(|(_, thread, _)| {
                        AgentsOverviewGroup::for_thread(thread) == AgentsOverviewGroup::Stopped
                    })
                    .count(),
            );
            if remaining == 0 || cursor.is_none() {
                break;
            }
            continue;
        }
        // Search controls how far to scan, not what a scope receipt owns. Keeping
        // the scanned rows and cursor lets edits reuse the same listing.
        if rows[start..]
            .iter()
            .any(|(_, thread, _)| search.is_empty() || matches_query(thread, search))
            || cursor.is_none()
            || store == Store::Default
        {
            break;
        }
    }
    let continuation = cursor.map_or(Continuation::End, |cursor| Continuation::More {
        cursor,
        store,
        sort,
    });
    Ok(BrowserBatch { rows, continuation })
}

fn unusable_index(page: &Result<ThreadListResponse, TypedRequestError>) -> bool {
    match page {
        Ok(page) => page.data.is_empty() && page.next_cursor.is_none(),
        Err(TypedRequestError::Server { source, .. }) if source.code == -32603 => [
            "state DB unavailable for filtered thread listing",
            "failed to list threads from state database",
            "failed to read indexed thread names",
        ]
        .into_iter()
        .any(|name| source.message.contains(name)),
        Err(_) => false,
    }
}
