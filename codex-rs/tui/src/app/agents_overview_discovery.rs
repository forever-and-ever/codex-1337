//! Demand-driven history discovery. Each source retains its cursor and unshown rows.
//! Each new query scans the active backend from the start with its own paging cursor.

use super::App;
use crate::app_event::AppEvent;
use crate::app_server_session::AppServerSession;
use codex_app_server_client::AppServerRequestHandle;
use codex_app_server_client::TypedRequestError;
use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::RequestId;
use codex_app_server_protocol::SessionSource;
use codex_app_server_protocol::Thread;
use codex_app_server_protocol::ThreadListParams;
use codex_app_server_protocol::ThreadListResponse;
use codex_app_server_protocol::ThreadLoadedListParams;
use codex_app_server_protocol::ThreadLoadedListResponse;
use codex_app_server_protocol::ThreadSortKey;
use codex_app_server_protocol::ThreadSourceKind;
use codex_protocol::ThreadId;
use codex_protocol::protocol::SubAgentSource;
use codex_state::PINNED_THREAD_SECTION_ID;
use std::collections::HashSet;
use std::collections::VecDeque;
use std::sync::PoisonError;
use tokio_util::task::AbortOnDropHandle;
use uuid::Uuid;

const PAGE_SIZE: u32 = 10;

// Pair each row with its batched receipt before buffering or merging source pages.
pub(super) fn listed_threads(page: ThreadListResponse) -> impl Iterator<Item = (Thread, bool)> {
    page.data.into_iter().map(move |thread| {
        let unread = page
            .read_states
            .as_ref()
            .and_then(|states| states.get(&thread.id))
            .is_some_and(|state| state.first_unread.is_some());
        (thread, unread)
    })
}

pub(super) async fn loaded_ids(handle: &AppServerRequestHandle) -> Result<Vec<String>, String> {
    let mut ids = Vec::new();
    let mut cursor = None;
    let mut seen = HashSet::new();
    loop {
        let page = handle
            .request_typed::<ThreadLoadedListResponse>(ClientRequest::ThreadLoadedList {
                request_id: RequestId::String(Uuid::new_v4().to_string()),
                params: ThreadLoadedListParams {
                    cursor,
                    limit: None,
                },
            })
            .await
            .map_err(|error| error.to_string())?;
        ids.extend(page.data);
        let Some(next) = page.next_cursor else {
            return Ok(ids);
        };
        if !seen.insert(next.clone()) {
            return Err("Repeated loaded thread cursor".into());
        }
        cursor = Some(next);
    }
}

pub(crate) async fn list_pinned_threads(
    handle: &AppServerRequestHandle,
) -> Result<Option<Vec<(Thread, bool)>>, String> {
    let mut threads = Vec::new();
    for source_kinds in [
        Vec::new(),
        vec![ThreadSourceKind::Exec, ThreadSourceKind::AppServer],
    ] {
        let mut cursor = None;
        let mut seen_cursors = HashSet::new();
        loop {
            let result = handle
                .request_typed::<ThreadListResponse>(ClientRequest::ThreadList {
                    request_id: RequestId::String(Uuid::new_v4().to_string()),
                    params: ThreadListParams {
                        include_attached_threads: false,
                        current_account_only: true,
                        included_thread_ids: None,
                        excluded_thread_ids: None,
                        originators: None,
                        cursor: cursor.clone(),
                        limit: Some(100),
                        attached_to_thread_id: None,
                        sort_key: Some(ThreadSortKey::SectionPosition),
                        sort_direction: None,
                        model_providers: Some(Vec::new()),
                        source_kinds: Some(source_kinds.clone()),
                        archived: Some(false),
                        section_id: Some(Some(PINNED_THREAD_SECTION_ID.to_string())),
                        project_id: None,
                        parent_thread_id: None,
                        ancestor_thread_id: None,
                        cwd: None,
                        use_state_db_only: true,
                        search_term: None,
                    },
                })
                .await;
            match result {
                Ok(page) => {
                    let next_cursor = page.next_cursor.clone();
                    threads.extend(listed_threads(page).filter(|(thread, _)| {
                        is_overview_thread(thread) && supports_shared_pinning(&thread.source)
                    }));
                    let Some(next_cursor) = next_cursor else {
                        break;
                    };
                    if !seen_cursors.insert(next_cursor.clone()) {
                        return Err("Pinned history returned a repeated cursor".to_string());
                    }
                    cursor = Some(next_cursor);
                }
                Err(TypedRequestError::Server { source, .. })
                    if matches!(source.code, -32602..=-32600) =>
                {
                    return Ok(None);
                }
                Err(error) => return Err(error.to_string()),
            }
        }
    }
    Ok(Some(threads))
}

pub(super) fn is_overview_thread(thread: &Thread) -> bool {
    !thread.ephemeral
        && thread.attached_to_thread_id.is_none()
        && thread.parent_thread_id.is_none()
        && !matches!(
            thread.source,
            SessionSource::SubAgent(SubAgentSource::ThreadSpawn { .. })
        )
}

pub(super) fn supports_shared_pinning(source: &SessionSource) -> bool {
    matches!(
        source,
        SessionSource::Cli | SessionSource::VsCode | SessionSource::Exec | SessionSource::AppServer
    ) || matches!(source, SessionSource::Custom(source) if matches!(source.as_str(), "atlas" | "chatgpt"))
}

#[derive(Clone, Debug)]
struct SourcePage {
    cursor: Option<String>,
    rows: VecDeque<(Thread, bool)>,
    exhausted: bool,
    sort_key: ThreadSortKey,
    page_size: u32,
}

impl Default for SourcePage {
    fn default() -> Self {
        Self {
            cursor: None,
            rows: VecDeque::new(),
            exhausted: false,
            sort_key: ThreadSortKey::RecencyAt,
            page_size: PAGE_SIZE,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct AgentsOverviewDiscovery {
    sources: [SourcePage; 2],
}

impl AgentsOverviewDiscovery {
    pub(super) fn has_more(&self) -> bool {
        self.sources
            .iter()
            .any(|source| !source.exhausted || !source.rows.is_empty())
    }

    pub(super) async fn next_batch(
        &mut self,
        handle: &AppServerRequestHandle,
        limit: usize,
    ) -> (Vec<(Thread, bool)>, bool) {
        self.next_batch_filtered(handle, limit, None).await
    }

    pub(super) async fn next_batch_filtered(
        &mut self,
        handle: &AppServerRequestHandle,
        limit: usize,
        query: Option<&str>,
    ) -> (Vec<(Thread, bool)>, bool) {
        // Only legacy remote pickers delegate filtering. No search text goes
        // into another installation's request, including observer pages.
        let (query, local) = match query {
            Some(text) if crate::controller::active() => {
                for source in &mut self.sources {
                    source.page_size = 100;
                }
                (None, Some(text.to_lowercase()))
            }
            _ => (query, None),
        };
        let [interactive, other] = &mut self.sources;
        let (left, right) = tokio::join!(
            interactive.fill(handle, Vec::new(), query),
            other.fill(
                handle,
                vec![ThreadSourceKind::Exec, ThreadSourceKind::AppServer],
                query,
            ),
        );
        let mut rows = Vec::new();
        for _ in 0..limit {
            let next = self
                .sources
                .iter()
                .enumerate()
                .filter_map(|(index, source)| {
                    source.rows.front().map(|(thread, _)| (index, thread))
                })
                .max_by(|(_, left), (_, right)| {
                    left.recency_at
                        .unwrap_or(left.updated_at)
                        .cmp(&right.recency_at.unwrap_or(right.updated_at))
                        .then_with(|| left.id.cmp(&right.id))
                })
                .map(|(index, _)| index);
            let Some(index) = next else { break };
            if let Some(row) = self.sources[index].rows.pop_front() {
                rows.push(row);
            }
        }
        if let Some(local) = local {
            rows.retain(|(thread, _)| matches_query(thread, &local));
        }
        (rows, left && right)
    }
}

impl SourcePage {
    async fn fill(
        &mut self,
        handle: &AppServerRequestHandle,
        source_kinds: Vec<ThreadSourceKind>,
        query: Option<&str>,
    ) -> bool {
        if self.exhausted || self.rows.len() >= PAGE_SIZE as usize {
            return true;
        }
        loop {
            let result = handle
                .request_typed::<ThreadListResponse>(ClientRequest::ThreadList {
                    request_id: RequestId::String(Uuid::new_v4().to_string()),
                    params: ThreadListParams {
                        include_attached_threads: false,
                        current_account_only: true,
                        included_thread_ids: None,
                        excluded_thread_ids: None,
                        attached_to_thread_id: None,
                        originators: None,
                        cursor: self.cursor.clone(),
                        limit: Some(self.page_size),
                        sort_key: Some(self.sort_key),
                        sort_direction: None,
                        model_providers: Some(Vec::new()),
                        source_kinds: Some(source_kinds.clone()),
                        archived: Some(false),
                        section_id: None,
                        project_id: None,
                        parent_thread_id: None,
                        ancestor_thread_id: None,
                        cwd: None,
                        use_state_db_only: true,
                        search_term: query.map(str::to_owned),
                    },
                })
                .await;
            match result {
                Err(TypedRequestError::Server { source, .. })
                    if self.sort_key == ThreadSortKey::RecencyAt
                        && matches!(source.code, -32600 | -32602)
                        && source.message.contains("recency_at") =>
                {
                    self.sort_key = ThreadSortKey::UpdatedAt;
                    self.cursor = None;
                }
                Ok(page) => {
                    if page.next_cursor.is_some() && page.next_cursor == self.cursor {
                        return false;
                    }
                    self.exhausted = page.next_cursor.is_none();
                    self.cursor = page.next_cursor.clone();
                    self.rows.extend(
                        listed_threads(page).filter(|(thread, _)| is_overview_thread(thread)),
                    );
                    return true;
                }
                Err(error) => {
                    tracing::warn!(%error, "failed to list more agent threads");
                    return false;
                }
            }
        }
    }
}

#[derive(Default)]
pub(super) struct HistorySearch {
    pub(super) id: Uuid,
    pub(super) cursor: AgentsOverviewDiscovery,
    /// Requested number of matches visible under the active status filter.
    pub(super) target: usize,
    pub(super) loading: bool,
    pub(super) failed: bool,
    pub(super) task: Option<AbortOnDropHandle<()>>,
}

pub(super) fn matches_query(thread: &Thread, query: &str) -> bool {
    if thread.id.to_ascii_lowercase().contains(query)
        || thread
            .git_info
            .as_ref()
            .and_then(|git| git.branch.as_deref())
            .is_some_and(|branch| branch.to_ascii_lowercase().contains(query))
    {
        return true;
    }
    let name = thread.name.as_deref().unwrap_or_default();
    let cwd = &thread.cwd;
    format!("{name} {} {cwd}", thread.preview)
        .to_lowercase()
        .contains(query)
}

impl App {
    pub(super) fn search_agents_overview(
        &mut self,
        app_server: &AppServerSession,
        id: Uuid,
        limit: usize,
    ) {
        let shared = std::sync::Arc::clone(&self.agents_overview.view_state);
        let mut state = shared.lock().unwrap_or_else(PoisonError::into_inner);
        let search_input = state.search.clone();
        let query = search_input.to_lowercase();
        let Some(search) = state.history.as_mut().filter(|search| search.id == id) else {
            return;
        };
        self.search_agents_overview_observers(id, &search_input, limit);
        let first = self.agents_overview.search_id != id;
        if self.reconnect.offline || (!first && (search.failed || !search.cursor.has_more())) {
            search.loading = false;
            return;
        }
        let mut cursor = std::mem::take(&mut search.cursor);
        if first {
            self.agents_overview.search_matches.clear();
            self.agents_overview.search_id = id;
        }
        for source in &mut cursor.sources {
            source.page_size = 100;
        }
        let backend_id = app_server.backend_id();
        let handle = app_server.request_handle();
        let tx = self.app_event_tx.clone();
        search.task = Some(AbortOnDropHandle::new(tokio::spawn(async move {
            if first {
                tokio::time::sleep(std::time::Duration::from_millis(180)).await;
            }
            loop {
                let (mut rows, ok) = cursor.next_batch(&handle, limit).await;
                rows.retain(|(thread, _)| matches_query(thread, &query));
                if rows.is_empty() && ok && cursor.has_more() {
                    continue;
                }
                tx.send(AppEvent::AgentsOverviewSearchPage {
                    id,
                    backend_id,
                    rows,
                    cursor,
                    ok,
                });
                return;
            }
        })));
    }

    pub(super) fn apply_agents_overview_search_page(
        &mut self,
        id: Uuid,
        rows: Vec<(Thread, bool)>,
        mut cursor: AgentsOverviewDiscovery,
        ok: bool,
    ) {
        let overview = &mut self.agents_overview;
        let mut state = overview
            .view_state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Some(search) = state.history.as_mut().filter(|s| s.id == id) else {
            return;
        };
        for (thread, unread) in rows {
            if let Ok(id) = codex_protocol::ThreadId::from_string(&thread.id)
                && !overview.threads.get(&id).is_some_and(Option::is_some)
                && !overview.removed_threads.contains(&id)
                && !overview.hidden_threads.contains(&id)
                && let std::collections::hash_map::Entry::Vacant(entry) =
                    overview.search_matches.entry(id)
            {
                entry.insert(thread);
                if unread {
                    overview.unread.insert(id);
                } else {
                    overview.unread.remove(&id);
                }
            }
        }
        // Cached tasks already occupy dashboard slots and cannot add search matches.
        for source in &mut cursor.sources {
            while source
                .rows
                .pop_front_if(|(thread, _)| {
                    ThreadId::from_string(&thread.id)
                        .is_ok_and(|id| overview.threads.get(&id).is_some_and(Option::is_some))
                })
                .is_some()
            {}
        }
        search.cursor = cursor;
        search.loading = false;
        search.failed = !ok;
        drop(state);
        self.repaint_agents_overview();
    }
}
