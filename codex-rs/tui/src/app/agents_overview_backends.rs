//! Non-selected backend inventories never attach to threads or receive approvals.

#[path = "agents_overview_stop.rs"]
mod stop;
pub(crate) use stop::InventoryStopResult;

#[path = "agents_overview_transport.rs"]
mod transport;
use transport::ObserverConnection;

use super::App;
use super::agents_overview::agents_overview_group;
use super::agents_overview::normalize_parents;
use super::agents_overview::overview_children;
use super::agents_overview_details::AgentsOverviewDetails;
use super::agents_overview_discovery::AgentsOverviewDiscovery;
use super::agents_overview_discovery::listed_threads;
use super::agents_overview_discovery::loaded_ids;
use super::agents_overview_view::AgentsOverviewRow;
use super::agents_overview_view::StopAvailability;
use crate::AppServerTarget;
use crate::app_event::AppEvent;
use crate::app_event_sender::AppEventSender;
use crate::app_server_session::AppServerSession;
use crate::backend_id::BackendId;
use codex_app_server_client::AppServerEvent;
use codex_app_server_client::AppServerRequestHandle;
use codex_app_server_client::RemoteAppServerClient;
use codex_app_server_client::RemoteAppServerConnectArgs;
use codex_app_server_client::RemoteAppServerEndpoint;
use codex_app_server_client::SshConnectionFailure;
use codex_app_server_client::ssh_connection_failure;
use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::RequestId;
use codex_app_server_protocol::Thread;
use codex_app_server_protocol::ThreadListParams;
use codex_app_server_protocol::ThreadListResponse;
use codex_app_server_protocol::ThreadSourceKind;
use codex_app_server_protocol::ThreadStatus;
use codex_protocol::ThreadId;
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::PoisonError;
use std::time::Duration;
use tokio_util::task::AbortOnDropHandle;
use uuid::Uuid;

const PAGE_SIZE: usize = 10;
const TIMEOUT: Duration = Duration::from_secs(10);
const REFRESH_INTERVAL: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct AgentsOverviewThread {
    pub(crate) backend: BackendId,
    pub(crate) thread_id: ThreadId,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum InventoryPage {
    Recent,
    Search(Uuid),
}

#[derive(Debug)]
pub(crate) enum AgentsOverviewCommand {
    Fork(ThreadId),
    Rename(ThreadId, String),
    Pin(ThreadId, bool),
    Stop(ThreadId),
    Hide(ThreadId),
    Confirm(ThreadId, crate::app_event::AgentsOverviewAction),
    Run(ThreadId, crate::app_event::AgentsOverviewAction),
}

impl AgentsOverviewCommand {
    pub(super) fn event(self, backend: Option<BackendId>) -> AppEvent {
        if let Some(backend) = backend {
            return AppEvent::ScopedAgentsOverviewCommand {
                backend,
                command: self,
            };
        }
        match self {
            Self::Fork(thread_id) => AppEvent::ForkAgentsOverviewThread { thread_id },
            Self::Rename(thread_id, name) => {
                AppEvent::RenameAgentsOverviewThread { thread_id, name }
            }
            Self::Pin(thread_id, pinned) => AppEvent::ToggleAgentsOverviewPin { thread_id, pinned },
            Self::Stop(thread_id) => AppEvent::StopAgentsOverviewThread { thread_id },
            Self::Hide(thread_id) => AppEvent::HideAgentsOverviewThread { thread_id },
            Self::Confirm(thread_id, action) => {
                AppEvent::ConfirmAgentsOverviewAction { thread_id, action }
            }
            Self::Run(thread_id, action) => AppEvent::RunAgentsOverviewAction { thread_id, action },
        }
    }
}

#[derive(Debug)]
pub(crate) struct InventoryBatch {
    depth: usize,
    rows: HashMap<ThreadId, (Thread, bool)>,
    cursor: AgentsOverviewDiscovery,
}

#[derive(Debug)]
pub(crate) enum InventoryError {
    Offline(String),
    ActionRequired(String),
}

impl InventoryError {
    pub(super) fn offline(diagnostic: impl Into<String>) -> Self {
        Self::Offline(diagnostic.into())
    }

    pub(super) fn diagnostic(&self) -> &str {
        match self {
            Self::Offline(diagnostic) | Self::ActionRequired(diagnostic) => diagnostic,
        }
    }

    fn connect(error: &std::io::Error) -> Self {
        let diagnostic = error.to_string();
        if ssh_connection_failure(error) == Some(SshConnectionFailure::ActionRequired) {
            Self::ActionRequired(diagnostic)
        } else {
            Self::Offline(diagnostic)
        }
    }
}

#[derive(Default)]
enum Fetch {
    #[default]
    Idle,
    Pending {
        id: Uuid,
        _task: AbortOnDropHandle<()>,
    },
    Ready,
    Offline(InventoryError),
}

#[derive(Default)]
struct Inventory {
    depth: usize,
    rows: HashMap<ThreadId, (Thread, bool)>,
    cursor: AgentsOverviewDiscovery,
    fetch: Fetch,
}

impl Inventory {
    fn has_more(&self) -> bool {
        matches!(self.fetch, Fetch::Ready) && self.cursor.has_more()
    }

    fn pending(&self) -> bool {
        matches!(self.fetch, Fetch::Pending { .. })
    }
}

#[derive(Clone)]
pub(super) struct InventoryObserver {
    client: ObserverConnection,
    endpoint: RemoteAppServerEndpoint,
}

impl InventoryObserver {
    pub(super) async fn read<T>(
        self,
        read: impl AsyncFnOnce(&AppServerRequestHandle) -> Result<T, InventoryError>,
    ) -> Result<T, InventoryError> {
        let mut lease = self
            .client
            .lease()
            .await
            .ok_or_else(|| InventoryError::offline("inventory connection closed"))?;
        let client = &mut lease.client;
        let result = tokio::time::timeout(TIMEOUT, async {
            let connected = if let Some(client) = client.as_mut() {
                client
            } else {
                let connected = connect_inventory(self.endpoint)
                    .await
                    .map_err(|error| InventoryError::connect(&error))?;
                client.insert(connected)
            };
            let handle = AppServerRequestHandle::Remote(connected.request_handle());
            tokio::select! {
                result = read(&handle) => result,
                failure = inventory_disconnected(connected) => Err(failure),
            }
        })
        .await
        .unwrap_or_else(|_| Err(InventoryError::offline("connection or listing timed out")));
        if matches!(result, Err(InventoryError::Offline(_))) {
            *client = None;
        }
        result
    }
}

#[derive(Default)]
struct Observer {
    hidden: HashSet<ThreadId>,
    recent: Inventory,
    search: Option<(Uuid, Inventory)>,
    client: Option<ObserverConnection>,
    refresh: Option<AbortOnDropHandle<()>>,
    failures: u32,
}

impl Observer {
    fn stale(&self) -> bool {
        self.failures > 0 || matches!(self.recent.fetch, Fetch::Offline(_))
    }
}

#[derive(Default)]
pub(super) struct AgentsOverviewBackends {
    pub(super) active: Option<BackendId>,
    events: Option<AppEventSender>,
    observers: BTreeMap<BackendId, Observer>,
    stopping: HashSet<AgentsOverviewThread>,
}

impl AgentsOverviewBackends {
    pub(super) fn stopping(&self, key: AgentsOverviewThread) -> bool {
        self.stopping.contains(&key)
    }

    pub(super) fn has_more(&self, page: InventoryPage) -> bool {
        self.observers.values().any(|observer| match page {
            InventoryPage::Recent => observer.recent.has_more(),
            InventoryPage::Search(id) => {
                matches!(observer.recent.fetch, Fetch::Ready)
                    && match observer.search.as_ref() {
                        Some((query, inventory)) if *query == id => inventory.has_more(),
                        _ => true,
                    }
            }
        })
    }
}

#[derive(Clone, Copy)]
enum Read<'a> {
    Refresh(Option<BackendId>),
    More,
    Search {
        id: Uuid,
        query: &'a str,
        limit: usize,
    },
}

impl App {
    pub(super) fn marked_thread(&self, key: AgentsOverviewThread) -> Option<&Thread> {
        if let Some(thread) = self.browser_inventory_thread(key) {
            return Some(thread);
        }
        if key.backend == self.agents_overview_owner() {
            return self.agents_overview.threads.get(&key.thread_id)?.as_ref();
        }
        let observer = self.agents_overview.backends.observers.get(&key.backend)?;
        observer
            .recent
            .rows
            .get(&key.thread_id)
            .map(|(thread, _)| thread)
    }
    pub(super) fn agents_overview_observer(
        &mut self,
        backend: BackendId,
    ) -> Option<InventoryObserver> {
        let (AppServerTarget::Remote { endpoint } | AppServerTarget::LocalDaemon { endpoint, .. }) =
            self.ssh_backends.target(backend)?
        else {
            return None;
        };
        let observer = self
            .agents_overview
            .backends
            .observers
            .entry(backend)
            .or_default();
        let client = observer
            .client
            .get_or_insert_with(ObserverConnection::default)
            .clone();
        Some(InventoryObserver { client, endpoint })
    }

    pub(super) fn agents_overview_observer_stale(&self, backend: BackendId) -> bool {
        self.agents_overview
            .backends
            .observers
            .get(&backend)
            .is_some_and(Observer::stale)
    }

    pub(super) fn agents_overview_inventory_hidden(&self, key: AgentsOverviewThread) -> bool {
        if key.backend == self.agents_overview_owner() {
            self.agents_overview.hidden_threads.contains(&key.thread_id)
        } else {
            self.agents_overview
                .backends
                .observers
                .get(&key.backend)
                .is_some_and(|observer| observer.hidden.contains(&key.thread_id))
        }
    }

    pub(super) fn agents_overview_owner(&self) -> BackendId {
        self.agents_overview
            .backends
            .active
            .unwrap_or_else(|| self.ssh_backends.primary_id())
    }

    pub(super) fn has_agents_overview_observers(&self) -> bool {
        self.ssh_backends.iter().next().is_some()
    }

    pub(super) fn agents_overview_backend_changed(&mut self, old: BackendId, new: BackendId) {
        let mut overview = std::mem::take(&mut self.agents_overview);
        let mut backends = std::mem::take(&mut overview.backends);
        let cached = overview
            .threads
            .iter()
            .filter_map(|(&id, thread)| {
                let thread = thread.as_ref()?;
                thread
                    .parent_thread_id
                    .is_none()
                    .then(|| (id, (thread.clone(), overview.unread.contains(&id))))
            })
            .collect();
        let old_observer = backends.observers.entry(old).or_default();
        old_observer.hidden = std::mem::take(&mut overview.hidden_threads);
        old_observer.recent.rows = cached;
        old_observer.recent.depth = old_observer.recent.rows.len();
        old_observer.recent.cursor = std::mem::take(&mut overview.discovery);
        old_observer.recent.fetch = Fetch::Idle;
        let arrived = backends.observers.remove(&new).unwrap_or_default();
        backends.active = Some(new);
        let visible_threads = std::mem::take(&mut overview.visible_threads);
        let view_state = Arc::clone(&overview.view_state);
        {
            let mut state = view_state.lock().unwrap_or_else(PoisonError::into_inner);
            state.reset_backend();
        }
        let mut next = super::agents_overview::AgentsOverviewState::default();
        next.backends = backends;
        next.browser_actions = std::mem::take(&mut overview.browser_actions);
        next.visible_threads = visible_threads;
        next.view_state = view_state;
        next.hidden_threads = arrived.hidden;
        for (id, (thread, unread)) in arrived.recent.rows {
            next.threads.insert(id, Some(thread));
            if unread {
                next.unread.insert(id);
            }
        }
        self.agents_overview = next;
    }

    pub(super) fn set_agents_overview_observer_events(&mut self, tx: AppEventSender) {
        self.agents_overview.backends.events = Some(tx);
    }

    fn agents_overview_observer_events(&self) -> AppEventSender {
        self.agents_overview
            .backends
            .events
            .as_ref()
            .unwrap_or(&self.app_event_tx)
            .clone()
    }

    pub(super) fn set_agents_overview_opening(&mut self, selection: Option<(BackendId, ThreadId)>) {
        self.agents_overview
            .view_state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .opening =
            selection.map(|(backend, thread_id)| AgentsOverviewThread { backend, thread_id });
    }

    pub(super) fn pause_hidden_agents_overview_observers(&mut self) {
        if self
            .chat_widget
            .selected_index_for_present_view(super::agents_overview::AGENTS_OVERVIEW_VIEW_ID)
            .is_some()
        {
            return;
        }
        self.agents_overview.browser_inventory.pause();
        for observer in self.agents_overview.backends.observers.values_mut() {
            if observer.client.take().is_some() {
                if observer.recent.pending() {
                    observer.recent.fetch = Fetch::Idle;
                }
                observer.search = None;
                observer.refresh = None;
            }
        }
    }

    pub(super) fn refresh_agents_overview_observers(&mut self, server: &AppServerSession) {
        if self.has_agents_overview_observers() {
            self.agents_overview.backends.active = Some(server.backend_id());
            self.read_agents_overview_observers(Read::Refresh(None));
        }
    }

    pub(super) fn refresh_agents_overview_observer(&mut self, backend: BackendId) {
        if self
            .chat_widget
            .selected_index_for_present_view(super::agents_overview::AGENTS_OVERVIEW_VIEW_ID)
            .is_some()
        {
            self.read_agents_overview_observers(Read::Refresh(Some(backend)));
        }
    }

    pub(super) fn more_agents_overview_observers(&mut self) {
        self.read_agents_overview_observers(Read::More);
    }

    pub(super) fn search_agents_overview_observers(&mut self, id: Uuid, query: &str, limit: usize) {
        self.read_agents_overview_observers(Read::Search { id, query, limit });
    }

    fn read_agents_overview_observers(&mut self, read: Read<'_>) {
        if !self.has_agents_overview_observers() {
            return;
        }
        let active = self.agents_overview_owner();
        let primary = self.ssh_backends.primary_id();
        let tx = self.agents_overview_observer_events();
        let owners = std::iter::once(primary).chain(
            self.ssh_backends
                .iter()
                .map(|(owner, _)| owner)
                .filter(|&owner| owner != primary),
        );
        for backend in owners.filter(|&owner| owner != active) {
            let Some(
                AppServerTarget::Remote { endpoint }
                | AppServerTarget::LocalDaemon { endpoint, .. },
            ) = self.ssh_backends.target(backend)
            else {
                continue;
            };
            let observer = self
                .agents_overview
                .backends
                .observers
                .entry(backend)
                .or_default();
            let (page, inventory, limit, query, reset) = match &read {
                Read::Refresh(only)
                    if only.is_none_or(|owner| owner == backend) && !observer.recent.pending() =>
                {
                    observer.refresh = None;
                    let limit = observer.recent.depth.max(PAGE_SIZE);
                    (
                        InventoryPage::Recent,
                        &mut observer.recent,
                        limit,
                        None,
                        true,
                    )
                }
                Read::More if observer.recent.has_more() => (
                    InventoryPage::Recent,
                    &mut observer.recent,
                    PAGE_SIZE,
                    None,
                    false,
                ),
                Read::Search { id, query, limit } => {
                    let first = observer
                        .search
                        .as_ref()
                        .is_none_or(|(search, _)| search != id);
                    if first {
                        observer.search = None;
                    }
                    if !matches!(observer.recent.fetch, Fetch::Ready) {
                        continue;
                    }
                    let (_, inventory) = observer
                        .search
                        .get_or_insert_with(|| (*id, Inventory::default()));
                    if !first && !inventory.has_more() {
                        continue;
                    }
                    (
                        InventoryPage::Search(*id),
                        inventory,
                        *limit,
                        Some((*query).to_owned()),
                        first,
                    )
                }
                _ => continue,
            };
            let request = Uuid::new_v4();
            let cursor = if reset {
                AgentsOverviewDiscovery::default()
            } else {
                inventory.cursor.clone()
            };
            let tx = tx.clone();
            let client = observer
                .client
                .get_or_insert_with(ObserverConnection::default)
                .clone();
            let marks = (reset && query.is_none()).then(|| {
                self.chat_marks
                    .on_backend(backend)
                    .map(|id| id.to_string())
                    .collect()
            });
            let task = tokio::spawn(async move {
                if matches!(page, InventoryPage::Search(_)) && reset {
                    tokio::time::sleep(Duration::from_millis(180)).await;
                }
                let result =
                    fetch_inventory(client, endpoint, cursor, query.as_deref(), limit, marks).await;
                tx.send(AppEvent::AgentsOverviewInventoryLoaded {
                    backend,
                    page,
                    request,
                    reset,
                    result,
                });
            });
            inventory.fetch = Fetch::Pending {
                id: request,
                _task: AbortOnDropHandle::new(task),
            };
        }
    }

    pub(super) fn apply_agents_overview_inventory(
        &mut self,
        backend: BackendId,
        page: InventoryPage,
        request: Uuid,
        reset: bool,
        result: Result<InventoryBatch, InventoryError>,
    ) {
        let tx = self.agents_overview_observer_events();
        let Some(observer) = self.agents_overview.backends.observers.get_mut(&backend) else {
            return;
        };
        let search_id = self
            .agents_overview
            .view_state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .history
            .as_ref()
            .map(|search| search.id);
        let inventory = match page {
            InventoryPage::Recent => &mut observer.recent,
            InventoryPage::Search(id) if search_id == Some(id) => {
                let Some((_, inventory)) =
                    observer.search.as_mut().filter(|(search, _)| *search == id)
                else {
                    return;
                };
                inventory
            }
            InventoryPage::Search(_) => return,
        };
        if !matches!(inventory.fetch, Fetch::Pending { id, .. } if request == id) {
            return;
        }
        match result {
            Ok(batch) => {
                if reset {
                    inventory.depth = batch.depth;
                    inventory.rows = batch.rows;
                } else {
                    inventory.depth += batch.depth;
                    inventory.rows.extend(batch.rows);
                }
                inventory.cursor = batch.cursor;
                inventory.fetch = Fetch::Ready;
            }
            Err(error) => {
                tracing::warn!(?backend, error = %error.diagnostic(), "could not load backend inventory");
                inventory.fetch = Fetch::Offline(error);
            }
        }
        if page == InventoryPage::Recent {
            let delay = match &inventory.fetch {
                Fetch::Offline(InventoryError::ActionRequired(_)) => None,
                Fetch::Offline(_) => {
                    observer.failures = (observer.failures + 1).min(5);
                    Some(Duration::from_secs(1 << observer.failures).min(Duration::from_secs(30)))
                }
                Fetch::Ready => {
                    if observer.failures > 0 {
                        observer.search = None;
                    }
                    observer.failures = 0;
                    Some(REFRESH_INTERVAL)
                }
                Fetch::Idle | Fetch::Pending { .. } => {
                    unreachable!("completed inventory must be settled")
                }
            };
            observer.refresh = delay.map(|delay| {
                AbortOnDropHandle::new(tokio::spawn(async move {
                    tokio::time::sleep(delay).await;
                    tx.send(AppEvent::RefreshAgentsOverviewObserver(backend));
                }))
            });
        }
        self.repaint_agents_overview();
    }

    pub(super) fn observed_agents_overview_rows(
        &self,
        search: Option<Uuid>,
    ) -> Vec<AgentsOverviewRow> {
        let mut rows = Vec::new();
        for (&backend, observer) in &self.agents_overview.backends.observers {
            let badge = self
                .ssh_backends
                .name(backend)
                .map(|alias| format!("@{alias}"));
            let stale = observer.stale();
            let children =
                overview_children(observer.recent.rows.values().map(|(thread, _)| thread));
            let mut push = |(&thread_id, (thread, unread)): (&ThreadId, &(Thread, bool)),
                            search_id| {
                if observer.hidden.contains(&thread_id)
                    || thread.parent_thread_id.is_some()
                    || thread.attached_to_thread_id.is_some()
                {
                    return;
                }
                let key = AgentsOverviewThread { backend, thread_id };
                let stop = if self.agents_overview.backends.stopping.contains(&key) {
                    StopAvailability::Pending
                } else if !stale
                    && observer.client.is_some()
                    && matches!(thread.status, ThreadStatus::Active { .. })
                {
                    StopAvailability::Ready
                } else {
                    StopAvailability::Unavailable
                };
                rows.push(AgentsOverviewRow {
                    key,
                    mark: self.chat_marks.letter(key),
                    directory_receipt: None,
                    stop,
                    search_id,
                    details: AgentsOverviewDetails::default(),
                    group: agents_overview_group(thread, &children),
                    thread: thread.clone(),
                    badge: badge.clone(),
                    stale,
                    is_current: false,
                    unread: *unread,
                    has_voice: false,
                });
            };
            for row in &observer.recent.rows {
                push(row, None);
            }
            if let Some((id, inventory)) = &observer.search
                && Some(*id) == search
            {
                for row in inventory
                    .rows
                    .iter()
                    .filter(|(id, _)| !observer.recent.rows.contains_key(id))
                {
                    push(row, Some(*id));
                }
            }
        }
        rows
    }

    pub(super) fn agents_overview_observer_status(&self, search: Option<Uuid>) -> Vec<String> {
        self.agents_overview
            .backends
            .observers
            .iter()
            .filter_map(|(&backend, observer)| {
                let label = self
                    .ssh_backends
                    .name(backend)
                    .map_or_else(|| "Local".to_owned(), |alias| format!("@{alias}"));
                let fetch = search
                    .and_then(|id| observer.search.as_ref().filter(|(search, _)| *search == id))
                    .map_or(&observer.recent.fetch, |(_, inventory)| &inventory.fetch);
                match fetch {
                    Fetch::Pending { .. } if observer.failures > 0 => {
                        Some(format!("{label} offline · retrying"))
                    }
                    Fetch::Pending { .. } if observer.recent.rows.is_empty() => {
                        Some(format!("{label} loading…"))
                    }
                    Fetch::Offline(InventoryError::ActionRequired(error)) => {
                        let diagnostic = super::agents_overview_details::preview_text(error);
                        Some(format!(
                            "{label} unavailable: {diagnostic} · reopen to retry"
                        ))
                    }
                    Fetch::Offline(InventoryError::Offline(_)) => {
                        Some(format!("{label} offline · retrying"))
                    }
                    Fetch::Idle | Fetch::Ready | Fetch::Pending { .. } => None,
                }
            })
            .collect()
    }
}

pub(in crate::app) async fn connect_inventory(
    endpoint: RemoteAppServerEndpoint,
) -> std::io::Result<RemoteAppServerClient> {
    RemoteAppServerClient::connect(RemoteAppServerConnectArgs {
        required_human_approval: false,
        endpoint,
        client_name: "codex-tui".into(),
        client_version: env!("CARGO_PKG_VERSION").into(),
        experimental_api: true,
        mcp_server_openai_form_elicitation: false,
        opt_out_notification_methods: Vec::new(),
        channel_capacity: crate::DEFAULT_IN_PROCESS_CHANNEL_CAPACITY,
    })
    .await
}

async fn inventory_disconnected(client: &mut RemoteAppServerClient) -> InventoryError {
    loop {
        match client.next_event().await {
            Some(AppServerEvent::Disconnected { message }) => {
                return InventoryError::offline(message);
            }
            None => return InventoryError::offline("inventory connection closed"),
            Some(_) => {}
        }
    }
}

async fn fetch_inventory(
    client: ObserverConnection,
    endpoint: RemoteAppServerEndpoint,
    cursor: AgentsOverviewDiscovery,
    query: Option<&str>,
    limit: usize,
    marks: Option<Vec<String>>,
) -> Result<InventoryBatch, InventoryError> {
    InventoryObserver { client, endpoint }
        .read(async |handle| {
            let mut batch = collect_batch(cursor, handle, query, limit).await?;
            if let Some(mut ids) = marks {
                ids.extend(loaded_ids(handle).await.map_err(InventoryError::offline)?);
                supplement_families(handle, &mut batch.rows, ids).await?;
            }
            Ok(batch)
        })
        .await
}

async fn collect_batch(
    mut cursor: AgentsOverviewDiscovery,
    handle: &AppServerRequestHandle,
    query: Option<&str>,
    limit: usize,
) -> Result<InventoryBatch, InventoryError> {
    let mut rows = HashMap::new();
    while rows.len() < limit && cursor.has_more() {
        let (threads, ok) = cursor
            .next_batch_filtered(handle, limit - rows.len(), query)
            .await;
        if !ok {
            return Err(InventoryError::offline(
                "server did not return a complete list",
            ));
        }
        rows.extend(threads.into_iter().filter_map(|(thread, unread)| {
            let id = ThreadId::from_string(&thread.id).ok()?;
            Some((id, (thread, unread)))
        }));
    }
    Ok(InventoryBatch {
        depth: rows.len(),
        rows,
        cursor,
    })
}

// Loaded and marked families are outside the recency cursor. Counting them
// towards refresh depth would grow the dashboard on every timer tick.
pub(super) async fn supplement_families(
    handle: &AppServerRequestHandle,
    rows: &mut HashMap<ThreadId, (Thread, bool)>,
    mut pending: Vec<String>,
) -> Result<(), InventoryError> {
    let mut seen = rows.keys().map(ToString::to_string).collect::<HashSet<_>>();
    loop {
        pending.retain(|id| seen.insert(id.clone()));
        if pending.is_empty() {
            return Ok(());
        }
        let mut parents = Vec::new();
        indexed_threads(handle, &pending, |id, thread, unread| {
            if let Some(parent) = &thread.parent_thread_id {
                parents.push(parent.clone());
            }
            rows.insert(id, (thread, unread));
        })
        .await?;
        pending = parents;
    }
}

pub(super) async fn indexed_threads(
    handle: &AppServerRequestHandle,
    pending: &[String],
    mut accept: impl FnMut(ThreadId, Thread, bool),
) -> Result<(), InventoryError> {
    let mut kinds = crate::resume_source_kinds(true);
    kinds.push(ThreadSourceKind::SubAgentThreadSpawn);
    for ids in pending.chunks(100) {
        let mut cursor = None;
        let mut cursors = HashSet::new();
        loop {
            let page = handle
                .request_typed::<ThreadListResponse>(ClientRequest::ThreadList {
                    request_id: RequestId::String(Uuid::new_v4().to_string()),
                    params: ThreadListParams {
                        current_account_only: true,
                        included_thread_ids: Some(ids.to_vec()),
                        model_providers: Some(Vec::new()),
                        source_kinds: Some(kinds.clone()),
                        archived: Some(false),
                        use_state_db_only: true,
                        cursor,
                        limit: Some(100),
                        include_attached_threads: false,
                        excluded_thread_ids: None,
                        sort_key: None,
                        sort_direction: None,
                        originators: None,
                        section_id: None,
                        project_id: None,
                        cwd: None,
                        search_term: None,
                        parent_thread_id: None,
                        ancestor_thread_id: None,
                        attached_to_thread_id: None,
                    },
                })
                .await
                .map_err(|err| InventoryError::offline(err.to_string()))?;
            let next = page.next_cursor.clone();
            for (mut thread, unread) in listed_threads(page) {
                if thread.ephemeral
                    || thread.attached_to_thread_id.is_some()
                    || !ids.contains(&thread.id)
                {
                    continue;
                }
                normalize_parents(std::iter::once(&mut thread));
                if let Ok(id) = ThreadId::from_string(&thread.id) {
                    accept(id, thread, unread);
                }
            }
            let Some(next) = next else { break };
            if !cursors.insert(next.clone()) {
                return Err(InventoryError::offline("repeated family metadata cursor"));
            }
            cursor = Some(next);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::agents_overview::tests::overview_thread;
    use crate::app::test_support::make_test_app;
    use crate::app::tests::disconnect::serve_reconnect_requests;
    use crate::app::tests::test_turn;
    use crate::app_server_session::ThreadParamsMode;
    use crate::bottom_pane::BottomPaneView;
    use crate::ssh_backends::SshBackends;
    use codex_app_server_client::AppServerClient;
    use codex_app_server_protocol::JSONRPCRequest;
    use codex_app_server_protocol::ThreadHistoryMode;
    use codex_app_server_protocol::TurnStatus;
    use color_eyre::eyre::eyre;
    use crossterm::event::KeyCode;
    use crossterm::event::KeyEvent;
    use crossterm::event::KeyModifiers;
    use serde_json::Value;
    use serde_json::json;
    use tokio::net::TcpListener;

    async fn fixture(
        mut response: impl FnMut(JSONRPCRequest) -> Option<Value> + Send + 'static,
    ) -> color_eyre::Result<(
        RemoteAppServerClient,
        AbortOnDropHandle<color_eyre::Result<Vec<String>>>,
    )> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let endpoint = crate::resolve_remote_addr(&format!("ws://{}", listener.local_addr()?))?;
        let server = AbortOnDropHandle::new(tokio::spawn(async move {
            let (stream, _) = listener.accept().await?;
            let socket = tokio_tungstenite::accept_async(stream).await?;
            serve_reconnect_requests(socket, |request| std::future::ready(response(request))).await
        }));
        Ok((connect_inventory(endpoint).await?, server))
    }

    #[tokio::test]
    async fn agents_overview_preserves_same_id_on_two_hosts_when_one_goes_offline()
    -> color_eyre::Result<()> {
        let mut app = make_test_app().await;
        let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
        app.app_event_tx = AppEventSender::new(tx);
        let primary = BackendId::new();
        app.ssh_backends =
            SshBackends::new(primary, AppServerTarget::Embedded, vec!["home".parse()?]);
        let (remote, _) = app
            .ssh_backends
            .iter()
            .next()
            .ok_or_else(|| eyre!("home backend missing"))?;
        let id = ThreadId::new();
        let running = ThreadStatus::Active {
            active_flags: Vec::new(),
        };
        let local = overview_thread(id, None, "Local task", running.clone());
        let mut thread = overview_thread(id, None, "Remote task", running);
        thread.history_mode = ThreadHistoryMode::Paginated;
        let served = thread.clone();
        let child = ThreadId::new();
        let intervention = overview_thread(
            child,
            Some(id),
            "Approval",
            ThreadStatus::Active {
                active_flags: vec![codex_app_server_protocol::ThreadActiveFlag::WaitingOnApproval],
            },
        );
        let (remote_client, remote_server) = fixture(move |request| {
            let params = request.params?;
            if request.method == "thread/loaded/list" {
                return Some(json!({"result": {"data": [child], "nextCursor": null}}));
            }
            if request.method == "thread/list" {
                assert_eq!(params["currentAccountOnly"], true);
                assert_eq!(params["archived"], false);
                if params["includedThreadIds"] == json!([child]) {
                    return Some(json!({"result": {"data": [intervention], "nextCursor":null}}));
                }
                assert_eq!(params["includedThreadIds"], json!([id]));
                return Some(json!({"result": {"data": [served], "nextCursor":null}}));
            }
            assert_eq!(params["threadId"], id.to_string());
            match request.method.as_str() {
                "thread/read" => Some(json!({"result": {"thread": served}})),
                "thread/turns/list" => Some(json!({"result": {"data": [
                    test_turn("home-turn", TurnStatus::InProgress, Vec::new()),
                ]}})),
                "turn/interrupt" => {
                    assert_eq!(params["turnId"], "home-turn");
                    Some(json!({"result": {}}))
                }
                _ => None,
            }
        })
        .await?;
        let (local_client, local_server) = fixture(|_| None).await?;
        let mut app_server = AppServerSession::new(
            primary,
            AppServerClient::Remote(local_client),
            ThreadParamsMode::Embedded,
        );
        let mut tui = crate::tui::test_support::make_test_tui()?;
        // Neither the loaded child nor its parent is in the recent page.
        let mut supplement = HashMap::new();
        let handle = AppServerRequestHandle::Remote(remote_client.request_handle());
        let loaded = loaded_ids(&handle).await.map_err(|error| eyre!(error))?;
        supplement_families(&handle, &mut supplement, loaded)
            .await
            .map_err(|error| eyre!("{}", error.diagnostic()))?;
        drop(handle);
        let mut observer = Observer {
            client: Some(ObserverConnection::new(Some(remote_client))),
            ..Observer::default()
        };
        observer.recent.rows = supplement;
        observer.recent.fetch = Fetch::Ready;
        app.agents_overview
            .backends
            .observers
            .insert(remote, observer);
        let remote_key = AgentsOverviewThread {
            backend: remote,
            thread_id: id,
        };
        let local_key = AgentsOverviewThread {
            backend: primary,
            thread_id: id,
        };
        let mut view = app.agents_overview_with_selection(vec![local.clone()], Some(remote_key));
        assert_eq!(view.thread_keys().len(), 2);
        assert_eq!(view.thread_keys()[0], remote_key);
        assert_eq!(
            view.rows[0].group,
            crate::app::agents_overview_view::AgentsOverviewGroup::NeedsIntervention
        );
        assert_eq!(
            view.thread_keys()[view
                .selected_index()
                .ok_or_else(|| eyre!("remote selected"))?],
            remote_key
        );
        view.handle_key_event(KeyCode::Enter.into());
        assert!(matches!(events.try_recv(), Ok(AppEvent::OpenBackendThread {
            backend, thread_id
        }) if backend == remote && thread_id == id));

        view.handle_key_event(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL));
        let stop = events.try_recv()?;
        assert!(matches!(stop, AppEvent::ScopedAgentsOverviewCommand {
            backend,
            command: AgentsOverviewCommand::Stop(thread_id),
        } if backend == remote && thread_id == id));
        Box::pin(app.handle_event(&mut tui, &mut app_server, stop)).await?;
        assert!(app.agents_overview.backends.stopping(remote_key));
        let stopped = tokio::time::timeout(TIMEOUT, events.recv())
            .await?
            .ok_or_else(|| eyre!("missing stop result"))?;
        assert!(matches!(stopped, AppEvent::AgentsOverviewInventoryStopped {
            key, result: InventoryStopResult::Settled,
        } if key == remote_key));
        Box::pin(app.handle_event(&mut tui, &mut app_server, stopped)).await?;
        let observer = app
            .agents_overview
            .backends
            .observers
            .get_mut(&remote)
            .ok_or_else(|| eyre!("home inventory missing"))?;
        let client = observer
            .client
            .take()
            .ok_or_else(|| eyre!("home connection missing"))?;
        let client = client
            .try_lease()
            .and_then(|mut lease| lease.client.take())
            .ok_or_else(|| eyre!("home client missing"))?;
        client.shutdown().await?;
        app_server.shutdown().await?;
        assert_eq!(local_server.await??, ["initialize"]);
        assert_eq!(
            remote_server.await??,
            [
                "initialize",
                "thread/loaded/list",
                "thread/list",
                "thread/list",
                "thread/read",
                "thread/turns/list",
                "turn/interrupt"
            ]
        );

        let request = Uuid::new_v4();
        observer.recent.fetch = Fetch::Pending {
            id: request,
            _task: AbortOnDropHandle::new(tokio::spawn(std::future::pending())),
        };
        app.apply_agents_overview_inventory(
            remote,
            InventoryPage::Recent,
            request,
            true,
            Err(InventoryError::offline("SSH timed out")),
        );
        let mut view = app.agents_overview_with_selection(vec![local.clone()], Some(remote_key));
        let selected = &view.rows[view
            .selected_index()
            .ok_or_else(|| eyre!("remote still selected"))?];
        assert_eq!(selected.key, remote_key);
        assert_eq!(selected.badge.as_deref(), Some("@home"));
        assert!(selected.stale);
        view.handle_key_event(KeyCode::Enter.into());
        view.handle_key_event(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL));
        assert!(events.try_recv().is_err());

        let mut view = app.agents_overview_with_selection(vec![local], Some(local_key));
        assert_eq!(
            view.thread_keys()[view
                .selected_index()
                .ok_or_else(|| eyre!("local selected"))?],
            local_key
        );
        view.handle_key_event(KeyCode::Enter.into());
        assert!(matches!(events.try_recv(), Ok(AppEvent::OpenBackendThread {
            backend, thread_id
        }) if backend == primary && thread_id == id));
        Ok(())
    }
}
