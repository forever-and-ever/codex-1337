//! Disposable Work projection: one entry per item identity within the attached thread.
//! Custody belongs to a turn or a Code Mode execution; owned events re-parent, never duplicate.
//! Item terminals end either custody, owner terminals reap their members, and refresh rebuilds
//! pending state. Nothing here executes work, owns a runtime, or changes transcript captures.

use super::Action;
use super::Key;
use super::Row;
use crate::code_mode_transcript::Admission;
use crate::code_mode_transcript::Source;
use crate::exec_command::split_command_string;
use crate::exec_command::strip_bash_lc_and_escape;
use crate::history_cell::code_mode_owner_label;
use crate::history_cell::sanitize_user_text;
use codex_app_server_protocol::CodeModeEvent;
use codex_app_server_protocol::CodeModeOwner;
use codex_app_server_protocol::CollabAgentTool;
use codex_app_server_protocol::CollabAgentToolCallStatus;
use codex_app_server_protocol::CommandExecutionStatus;
use codex_app_server_protocol::DynamicToolCallStatus;
use codex_app_server_protocol::McpToolCallStatus;
use codex_app_server_protocol::PatchApplyStatus;
use codex_app_server_protocol::ServerNotification;
use codex_app_server_protocol::ThreadItemPayload;
use codex_app_server_protocol::Turn;
use codex_app_server_protocol::TurnStatus;
use codex_protocol::ThreadId;
use codex_protocol::models::ResponseItem;
use ratatui::text::Line;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::collections::HashSet;
use std::collections::btree_map::Entry;
use std::sync::Arc;
use std::time::Instant;

#[derive(Debug)]
pub(crate) struct Operations {
    stage: Stage,
    active_turn: Option<String>,
    closed_turns: Recent<Instant, ()>,
    capacity: usize,
    items: BTreeMap<String, Operation>,
    completed: Recent<Instant, ()>,
    executions: BTreeMap<String, Execution>,
    finished: Recent<i64, CodeModeOwner>,
}

#[derive(Debug, Default)]
enum Stage {
    #[default]
    Unbound,
    Attached(ThreadId),
    Closed(ThreadId),
}

#[derive(Debug)]
enum Pending {
    Item(Box<ThreadItemPayload>),
    Call(String),
}

#[derive(Debug, PartialEq, Eq)]
enum Custody {
    Turn(String),
    Execution(String),
}

#[derive(Debug)]
struct Operation {
    custody: Custody,
    source: Source,
    work: Pending,
}

/// A replay window has two orders: lookup by identity and eviction by
/// (rank, identity). Keep a single allocation for the key in both indexes.
#[derive(Debug)]
struct Recent<R, T> {
    by_id: HashMap<Arc<str>, (R, T)>,
    by_age: BTreeSet<(R, Arc<str>)>,
}

impl<R, T> Default for Recent<R, T> {
    fn default() -> Self {
        Self {
            by_id: HashMap::new(),
            by_age: BTreeSet::new(),
        }
    }
}

impl<R: Copy + Ord, T> Recent<R, T> {
    fn contains(&self, id: &str) -> bool {
        self.by_id.contains_key(id)
    }

    fn get_mut(&mut self, id: &str) -> Option<&mut T> {
        self.by_id.get_mut(id).map(|(_, value)| value)
    }

    fn insert(&mut self, id: &str, rank: R, value: T) {
        let id = Arc::<str>::from(id);
        if let Some((previous, _)) = self.by_id.insert(Arc::clone(&id), (rank, value)) {
            self.by_age.remove(&(previous, Arc::clone(&id)));
        }
        self.by_age.insert((rank, id));
    }

    fn trim(&mut self, capacity: usize) {
        while self.by_age.len() > capacity {
            let Some((_, id)) = self.by_age.pop_first() else {
                break;
            };
            self.by_id.remove(&id);
        }
    }
}

#[derive(Clone, Copy)]
enum Observation {
    Snapshot,
    Started,
    Completed,
}

impl Observation {
    fn source(self) -> Source {
        match self {
            Self::Snapshot => Source::Historical,
            Self::Started | Self::Completed => Source::Live,
        }
    }
}

#[derive(Debug)]
struct Execution {
    owner: CodeModeOwner,
    progress: Progress,
}

#[derive(Debug, Default)]
struct Progress {
    started: bool,
    waits: Vec<(String, Option<CodeModeOwner>)>,
    completed: Recent<Instant, ()>,
}

impl Operations {
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            stage: Stage::Unbound,
            active_turn: None,
            closed_turns: Recent::default(),
            capacity,
            items: BTreeMap::new(),
            completed: Recent::default(),
            executions: BTreeMap::new(),
            finished: Recent::default(),
        }
    }

    pub(crate) fn reconcile_turn(&mut self, turn: Option<String>) {
        if self.active_turn == turn {
            return;
        }
        if let Some(previous) = self.active_turn.take() {
            self.close_turn(&previous);
            self.reap(&Custody::Turn(previous));
            self.completed.trim(self.capacity);
        }
        self.active_turn = turn;
    }

    fn close_turn(&mut self, turn: &str) {
        if !self.closed_turns.contains(turn) {
            self.closed_turns.insert(turn, Instant::now(), ());
            self.closed_turns.trim(self.capacity);
        }
    }

    fn reap(&mut self, owner: &Custody) {
        self.items.retain(|id, operation| {
            if &operation.custody != owner {
                return true;
            }
            self.completed.insert(id, Instant::now(), ());
            false
        });
    }

    fn retire(&mut self, id: &str) {
        self.items.remove(id);
        self.completed.insert(id, Instant::now(), ());
    }

    fn finish_call(&mut self, id: &str) {
        if !self.completed.contains(id)
            && !self
                .items
                .get(id)
                .is_some_and(|item| matches!(item.work, Pending::Item(_)))
        {
            self.retire(id);
        }
    }

    fn trim(&mut self) {
        self.completed.trim(self.capacity);
        self.finished.trim(self.capacity);
    }

    pub(crate) fn reap_connection(&mut self) {
        self.items.clear();
        self.executions.clear();
        self.active_turn = None;
    }

    pub(crate) fn refresh(&mut self, thread_id: ThreadId, turns: &[Turn]) {
        if !matches!(self.stage, Stage::Attached(id) | Stage::Closed(id) if id == thread_id) {
            *self = Self::new(self.capacity);
        }
        self.reap_connection();
        self.stage = Stage::Attached(thread_id);
        self.active_turn = turns
            .iter()
            .rev()
            .find(|turn| turn.status == TurnStatus::InProgress)
            .map(|turn| turn.id.clone());
        for turn in turns
            .iter()
            .filter(|turn| turn.status != TurnStatus::InProgress)
        {
            self.close_turn(&turn.id);
        }

        // Reconcile terminal facts before older starts, without retaining the transcript's terminals.
        let finished = turns
            .iter()
            .flat_map(Turn::item_payloads)
            .filter_map(|item| {
                let ThreadItemPayload::CodeModeOwned(owned) = item else {
                    return None;
                };
                (owned.owner.thread_id == thread_id
                    && matches!(owned.payload().as_ref(), ThreadItemPayload::CodeMode(fact)
                    if matches!(fact.event, CodeModeEvent::Finished { .. })))
                .then_some((owned.owner.exec_call_id.clone(), owned))
            })
            .collect::<BTreeMap<_, _>>();
        let mut retired = finished.values().copied().collect::<Vec<_>>();
        retired.sort_unstable_by_key(|owned| owned.owner.started_at_ms);
        let recent = retired
            .into_iter()
            .rev()
            .take(self.capacity)
            .map(|owned| owned.owner.exec_call_id.clone())
            .collect::<HashSet<_>>();
        for (id, owned) in &finished {
            if recent.contains(id) || self.finished.contains(id) {
                self.owned_item(&owned.owner, owned.payload(), Observation::Snapshot);
            }
        }
        for turn in turns {
            for item in turn.item_payloads() {
                if let ThreadItemPayload::CodeModeOwned(owned) = item {
                    if owned.owner.thread_id == thread_id
                        && !finished.contains_key(&owned.owner.exec_call_id)
                    {
                        self.owned_item(&owned.owner, owned.payload(), Observation::Snapshot);
                    }
                } else if self.active_turn.as_ref() == Some(&turn.id) {
                    self.direct_item(&turn.id, item, Observation::Snapshot);
                }
            }
        }
        // A refresh is a single observation: see all completions before
        // evicting any that might suppress a start from the same snapshot.
        for execution in self.executions.values_mut() {
            execution.progress.completed.trim(self.capacity);
        }
        self.trim();
    }

    pub(crate) fn notification(&mut self, notification: &ServerNotification) {
        let admission = match Admission::notification(notification, Source::Live) {
            Ok(admission) => admission,
            Err(error) => {
                tracing::warn!(%error, "invalid live-work Code Mode notification");
                return;
            }
        };
        let native = admission
            .as_ref()
            .map_or(notification, Admission::native_notification);
        let thread = match native {
            ServerNotification::TurnStarted(n) => &n.thread_id,
            ServerNotification::TurnCompleted(n) => &n.thread_id,
            ServerNotification::ItemStarted(n) => &n.thread_id,
            ServerNotification::ItemCompleted(n) => &n.thread_id,
            ServerNotification::RawResponseItemCompleted(n) => &n.thread_id,
            ServerNotification::StreamItemsDiscarded(n) => &n.thread_id,
            ServerNotification::ThreadClosed(n) => &n.thread_id,
            _ => return,
        };
        let Ok(thread_id) = ThreadId::from_string(thread) else {
            return;
        };
        match self.stage {
            Stage::Unbound => self.stage = Stage::Attached(thread_id),
            Stage::Attached(id) if id == thread_id => {}
            Stage::Closed(id)
                if id == thread_id
                    && matches!(native, ServerNotification::TurnStarted(n)
                    if !self.closed_turns.contains(&n.turn.id)) =>
            {
                self.stage = Stage::Attached(id);
            }
            _ => return,
        }
        if let Some(admission) = admission {
            match admission.native_notification() {
                ServerNotification::ItemStarted(n) => {
                    self.owned_item(&admission.owner, &n.item.payload, Observation::Started);
                }
                ServerNotification::ItemCompleted(n) => {
                    self.owned_item(&admission.owner, &n.item.payload, Observation::Completed);
                }
                _ => {}
            }
            self.trim();
            return;
        }
        match native {
            ServerNotification::TurnStarted(n) if !self.closed_turns.contains(&n.turn.id) => {
                self.reconcile_turn(Some(n.turn.id.clone()));
                for item in n.turn.item_payloads() {
                    self.direct_item(&n.turn.id, item, Observation::Snapshot);
                }
            }
            ServerNotification::TurnCompleted(n) => {
                self.close_turn(&n.turn.id);
                self.reap(&Custody::Turn(n.turn.id.clone()));
                if self.active_turn.as_ref() == Some(&n.turn.id) {
                    self.active_turn = None;
                }
            }
            ServerNotification::ItemStarted(n) if self.accepts_turn(&n.turn_id) => {
                self.direct_item(&n.turn_id, &n.item.payload, Observation::Started);
            }
            ServerNotification::ItemCompleted(n) => {
                self.direct_item(&n.turn_id, &n.item.payload, Observation::Completed);
            }
            ServerNotification::RawResponseItemCompleted(n) if self.accepts_turn(&n.turn_id) => {
                self.raw_call(&n.turn_id, &n.item);
            }
            ServerNotification::StreamItemsDiscarded(n) => {
                for id in &n.item_ids {
                    self.retire(id);
                }
            }
            ServerNotification::ThreadClosed(_) => {
                self.stage = Stage::Closed(thread_id);
                self.reap_connection();
                self.completed = Recent::default();
                self.finished = Recent::default();
            }
            _ => {}
        }
        self.trim();
    }

    fn accepts_turn(&self, turn: &str) -> bool {
        !self.closed_turns.contains(turn)
            && self
                .active_turn
                .as_deref()
                .is_none_or(|active| active == turn)
    }

    fn direct_item(&mut self, turn: &str, item: &ThreadItemPayload, observation: Observation) {
        self.item(Custody::Turn(turn.to_owned()), item, observation);
    }

    fn item(&mut self, custody: Custody, item: &ThreadItemPayload, observation: Observation) {
        let id = item.id();
        if let Some(call) = output_call(item) {
            self.finish_call(call);
            return;
        }
        match item_lifetime(item, observation) {
            None => {}
            Some(Lifetime::Closed) => {
                if !self.completed.contains(id) {
                    self.retire(id);
                }
            }
            Some(Lifetime::Open) => {
                match &custody {
                    Custody::Turn(turn) if !self.accepts_turn(turn) => return,
                    Custody::Execution(exec) if self.finished.contains(exec) => {
                        self.retire(id);
                        return;
                    }
                    _ => {}
                }
                self.admit(custody, id, observation.source(), || {
                    Pending::Item(Box::new(item.clone()))
                });
            }
        }
    }

    /// A call identifies an operation before the concrete item is available.
    /// Either kind of observation can supply a more precise custodian.
    fn admit(
        &mut self,
        custody: Custody,
        id: &str,
        source: Source,
        work: impl FnOnce() -> Pending,
    ) {
        if self.completed.contains(id) {
            return;
        }
        match self.items.entry(id.to_owned()) {
            Entry::Vacant(slot) => {
                slot.insert(Operation {
                    custody,
                    source,
                    work: work(),
                });
            }
            Entry::Occupied(mut slot) => {
                let previous = slot.get_mut();
                if matches!(custody, Custody::Execution(_)) {
                    previous.custody = custody;
                }
                if !(source == Source::Historical && previous.source == Source::Live)
                    && let Pending::Item(item) = work()
                {
                    previous.work = Pending::Item(item);
                    previous.source = source;
                }
            }
        }
    }

    fn raw_call(&mut self, turn: &str, item: &ResponseItem) {
        match item {
            ResponseItem::FunctionCall {
                call_id,
                name,
                namespace,
                ..
            }
            | ResponseItem::CustomToolCall {
                call_id,
                name,
                namespace,
                ..
            } => {
                if self.executions.contains_key(call_id) || self.finished.contains(call_id) {
                    return;
                }
                self.admit(
                    Custody::Turn(turn.to_owned()),
                    call_id,
                    Source::Live,
                    || {
                        Pending::Call(namespace.as_ref().map_or_else(
                            || name.clone(),
                            |namespace| format!("{namespace}.{name}"),
                        ))
                    },
                );
            }
            ResponseItem::FunctionCallOutput {
                call_id: Some(call),
                ..
            }
            | ResponseItem::CustomToolCallOutput { call_id: call, .. } => {
                self.finish_call(call);
            }
            _ => {}
        }
    }

    fn owned_item(
        &mut self,
        owner: &CodeModeOwner,
        item: &ThreadItemPayload,
        observation: Observation,
    ) {
        let id = &owner.exec_call_id;
        let (known, progress) = if let Some(finished) = self.finished.get_mut(id) {
            (finished, None)
        } else {
            let execution = self
                .executions
                .entry(id.clone())
                .or_insert_with(|| Execution {
                    owner: owner.clone(),
                    progress: Progress::default(),
                });
            (&mut execution.owner, Some(&mut execution.progress))
        };
        if known.started_at_ms != owner.started_at_ms
            || known
                .cell_id
                .as_ref()
                .zip(owner.cell_id.as_ref())
                .is_some_and(|(old, new)| old != new)
        {
            tracing::warn!(exec_call_id = id, "conflicting live-work execution owner");
            return;
        }
        if known.cell_id.is_none() {
            known.cell_id.clone_from(&owner.cell_id);
        }
        let ThreadItemPayload::CodeMode(fact) = item else {
            self.item(Custody::Execution(id.clone()), item, observation);
            return;
        };
        if fact.exec_call_id != *id
            || fact
                .cell_id
                .as_ref()
                .zip(known.cell_id.as_ref())
                .is_some_and(|(fact, owner)| fact != owner)
        {
            return;
        }
        match &fact.event {
            CodeModeEvent::Started { .. } => {
                if let Some(live) = progress {
                    live.started = true;
                }
            }
            CodeModeEvent::Allocated => {}
            CodeModeEvent::ToolCall { call_id } => {
                if progress.is_some() {
                    self.admit(
                        Custody::Execution(id.clone()),
                        call_id,
                        observation.source(),
                        || Pending::Call("Tool call".to_owned()),
                    );
                } else {
                    self.retire(call_id);
                }
            }
            CodeModeEvent::WaitStarted { call_id, target } => {
                if let Some(live) = progress
                    && !live.completed.contains(call_id)
                    && !live.waits.iter().any(|(id, _)| id == call_id)
                {
                    live.waits.push((call_id.clone(), target.clone()));
                }
            }
            CodeModeEvent::WaitCompleted { call_id, .. } => {
                if let Some(live) = progress
                    && !live.completed.contains(call_id)
                {
                    live.waits.retain(|(id, _)| id != call_id);
                    live.completed.insert(call_id, Instant::now(), ());
                    if observation.source() == Source::Live {
                        live.completed.trim(self.capacity);
                    }
                }
                self.finish_call(call_id);
            }
            CodeModeEvent::Finished { .. } => {
                if let Some(execution) = self.executions.remove(id) {
                    self.finished
                        .insert(id, execution.owner.started_at_ms, execution.owner);
                    self.reap(&Custody::Execution(id.clone()));
                }
            }
        }
        // The typed execution supersedes the provider call, not a concrete child.
        self.finish_call(id);
    }

    pub(crate) fn rows(&self, thread_id: ThreadId) -> Vec<Row> {
        if !matches!(self.stage, Stage::Attached(id) if id == thread_id) {
            return Vec::new();
        }
        let mut rows = Vec::new();
        let mut children: HashMap<&str, Vec<Row>> = HashMap::new();
        for (id, operation) in &self.items {
            let (group, key) = match &operation.custody {
                Custody::Turn(turn) if self.accepts_turn(turn) => (
                    &mut rows,
                    Key::Operation {
                        thread_id,
                        id: id.clone(),
                    },
                ),
                Custody::Turn(_) => continue,
                Custody::Execution(exec) => (
                    children.entry(exec).or_default(),
                    Key::CodeModeCall {
                        thread_id,
                        exec_call_id: exec.clone(),
                        call_id: id.clone(),
                    },
                ),
            };
            if let Some(row) = operation_row(thread_id, key, id, &operation.work) {
                group.push(row);
            }
        }
        for (id, execution) in &self.executions {
            rows.extend(execution.rows(children.remove(id.as_str()).unwrap_or_default()));
        }
        rows
    }
}

impl Execution {
    fn rows(&self, mut children: Vec<Row>) -> Vec<Row> {
        let owner = &self.owner;
        let waits = &self.progress.waits;
        if !waits.is_empty() {
            let waiting = waits.iter().map(|(call, _)| call).collect::<HashSet<_>>();
            children.retain(|child| {
                !matches!(&child.key, Key::CodeModeCall { call_id, .. } if waiting.contains(call_id))
            });
        }
        let running = !children.is_empty()
            || (self.progress.started && !waits.iter().any(|(_, target)| target.is_some()));
        for (call_id, target) in waits {
            let target = target.as_ref().unwrap_or(owner);
            children.push(row(
                owner.thread_id,
                Key::CodeModeWait {
                    thread_id: owner.thread_id,
                    exec_call_id: owner.exec_call_id.clone(),
                    call_id: call_id.clone(),
                },
                call_id,
                line(format!("Waiting for ({})", code_mode_owner_label(target))),
                vec![line(format!(
                    "Agent {} · call {}",
                    target.thread_id, target.exec_call_id
                ))],
            ));
        }
        if !running {
            return children;
        }
        let mut row = row(
            owner.thread_id,
            Key::CodeMode {
                thread_id: owner.thread_id,
                exec_call_id: owner.exec_call_id.clone(),
            },
            &owner.exec_call_id,
            crate::render::header::leading(
                "Running",
                line(format!(" ({})", code_mode_owner_label(owner))),
            ),
            vec![line(format!("Call {}", owner.exec_call_id))],
        );
        row.children = children;
        vec![row]
    }
}

fn output_call(item: &ThreadItemPayload) -> Option<&str> {
    match item {
        ThreadItemPayload::FunctionCallOutput { call_id, .. } => call_id.as_deref(),
        ThreadItemPayload::ToolOutputTokens { call_id, .. } => Some(call_id),
        _ => None,
    }
}

enum Lifetime {
    Open,
    Closed,
}

fn item_lifetime(item: &ThreadItemPayload, observation: Observation) -> Option<Lifetime> {
    let pending = match item {
        ThreadItemPayload::CommandExecution { status, .. } => {
            *status == CommandExecutionStatus::InProgress
        }
        ThreadItemPayload::FileChange { status, .. } => *status == PatchApplyStatus::InProgress,
        ThreadItemPayload::McpToolCall { status, .. } => *status == McpToolCallStatus::InProgress,
        ThreadItemPayload::DynamicToolCall { status, .. } => {
            *status == DynamicToolCallStatus::InProgress
        }
        ThreadItemPayload::CollabAgentToolCall { status, .. } => {
            *status == CollabAgentToolCallStatus::InProgress
        }
        ThreadItemPayload::WebSearch(item) => match observation {
            Observation::Snapshot => item.action.is_none(),
            Observation::Started => true,
            Observation::Completed => false,
        },
        ThreadItemPayload::ImageGeneration(item) => match observation {
            Observation::Snapshot => item.status.is_empty() || item.status == "in_progress",
            Observation::Started => true,
            Observation::Completed => false,
        },
        ThreadItemPayload::Sleep(_)
        | ThreadItemPayload::ImageView { .. }
        | ThreadItemPayload::ContextCompaction { .. } => match observation {
            Observation::Snapshot => return None,
            Observation::Started => true,
            Observation::Completed => false,
        },
        _ => return None,
    };
    Some(if pending {
        Lifetime::Open
    } else {
        Lifetime::Closed
    })
}

fn operation_row(thread: ThreadId, key: Key, id: &str, work: &Pending) -> Option<Row> {
    let mut details = vec![line(format!("Call {id}"))];
    let summary = match work {
        Pending::Call(name) => name.clone(),
        Pending::Item(item) => match item.as_ref() {
            ThreadItemPayload::CommandExecution { command, cwd, .. } => {
                details.push(line(format!("Directory {cwd}")));
                let command = strip_bash_lc_and_escape(&split_command_string(command));
                format!("Command · {}", command.lines().next().unwrap_or_default())
            }
            ThreadItemPayload::McpToolCall { server, tool, .. } => format!("{server}.{tool}"),
            ThreadItemPayload::DynamicToolCall {
                namespace, tool, ..
            } => namespace
                .as_ref()
                .map_or_else(|| tool.clone(), |namespace| format!("{namespace}.{tool}")),
            ThreadItemPayload::FileChange { changes, .. } => {
                details.extend(changes.iter().map(|change| line(change.path.clone())));
                "Editing files".to_owned()
            }
            ThreadItemPayload::CollabAgentToolCall {
                tool,
                receiver_thread_ids,
                ..
            } => {
                details.extend(
                    receiver_thread_ids
                        .iter()
                        .map(|id| line(format!("Agent {id}"))),
                );
                match tool {
                    CollabAgentTool::Wait => "Waiting for agent updates".to_owned(),
                    _ => format!("Agent operation · {tool:?}"),
                }
            }
            ThreadItemPayload::WebSearch(item) => {
                if item.query.is_empty() {
                    "Searching the web".to_owned()
                } else {
                    format!("Web search · {}", item.query)
                }
            }
            ThreadItemPayload::ImageGeneration(_) => "Generating an image".to_owned(),
            ThreadItemPayload::ImageView { path, .. } => format!("Viewing image · {path}"),
            ThreadItemPayload::Sleep(item) => format!("Sleeping · {} ms", item.duration_ms),
            ThreadItemPayload::ContextCompaction { .. } => "Compacting context".to_owned(),
            _ => return None,
        },
    };
    Some(row(thread, key, id, line(summary), details))
}

fn row(
    thread_id: ThreadId,
    key: Key,
    item_id: &str,
    summary: Line<'static>,
    details: Vec<Line<'static>>,
) -> Row {
    Row {
        key,
        summary,
        details,
        children: Vec::new(),
        actions: vec![Action::RevealCall {
            thread_id,
            item_id: item_id.to_owned(),
        }],
    }
}

fn line(text: String) -> Line<'static> {
    Line::from(sanitize_user_text(text.into()).into_owned())
}
