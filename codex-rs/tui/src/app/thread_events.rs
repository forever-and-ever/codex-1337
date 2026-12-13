//! Thread event buffering and replay state for the TUI app.
//!
//! This module owns the per-thread event store used when the TUI switches between the main
//! conversation, subagents, and side conversations. It keeps buffered app-server notifications,
//! pending interactive request replay state, active-turn tracking, and saved composer state close
//! together with the replay behavior that consumes them.

mod work_connection;
use super::*;
use std::borrow::Cow;
use std::sync::atomic::Ordering;
pub(super) use work_connection::ConnectionEpoch;

#[derive(Debug, Clone)]
pub(super) struct ThreadEventSnapshot {
    pub(super) session: Option<ThreadSessionState>,
    pub(super) delegated_turns: Vec<String>,
    pub(super) turns: Vec<Turn>,
    pub(super) events: Vec<ThreadBufferedEvent>,
    pub(super) active_reasoning_item: Option<codex_app_server_protocol::ItemStartedNotification>,
    pub(super) input_state: Option<ThreadInputState>,
}

#[derive(Debug, Clone)]
pub(super) enum ThreadBufferedEvent {
    Notification(Box<ServerNotification>),
    Request(Box<ServerRequest>),
    HistoryEntryResponse(HistoryLookupResponse),
    InterruptFailure(Arc<ThreadInterruptFailure>),
    // Local receipt position only: no task creation or durable server state.
    FarmReceipt {
        thread_id: ThreadId,
        request_id: String,
    },
}

/// A snapshot can display this warning before the app loop receives its live copy.
/// Only replaying the event consumes live delivery, not inspecting a snapshot.
#[derive(Debug)]
pub(crate) struct ThreadInterruptFailure {
    pub(super) key: crate::backend_id::ThreadKey,
    pub(super) source: std::sync::Weak<Mutex<ThreadEventStore>>,
    pub(super) warning: codex_app_server_protocol::WarningNotification,
    pub(super) displayed: AtomicBool,
}

impl ThreadInterruptFailure {
    pub(super) fn display(&self, widget: &mut ChatWidget, replay: Option<ReplayKind>) {
        // A replay rebuilds the transcript. Live delivery can arrive on either side of it.
        if !self.displayed.swap(true, Ordering::Relaxed) || replay.is_some() {
            widget.handle_server_notification(
                ServerNotification::Warning(self.warning.clone()),
                replay,
            );
        }
    }
}

pub(super) fn confirmed_user_message_ids<'a>(
    turns: &'a [Turn],
    events: impl Iterator<Item = &'a ThreadBufferedEvent>,
) -> Vec<String> {
    turns
        .iter()
        .flat_map(Turn::item_payloads)
        .chain(events.filter_map(|event| {
            let ThreadBufferedEvent::Notification(notification) = event else {
                return None;
            };
            if let ServerNotification::ItemStarted(notification) = notification.as_ref() {
                Some(&notification.item.payload)
            } else if let ServerNotification::ItemCompleted(notification) = notification.as_ref() {
                Some(&notification.item.payload)
            } else {
                None
            }
        }))
        .filter_map(|item| {
            if let ThreadItemPayload::UserMessage { client_id, .. } = item {
                client_id.clone()
            } else {
                None
            }
        })
        .collect::<Vec<_>>()
}

fn is_voice_handoff_item(item: &ThreadItemPayload) -> bool {
    matches!(item, ThreadItemPayload::UserMessage { content, .. }
        if crate::chatwidget::realtime_delegation_input(content).is_some())
}

fn hide_private_items_after_voice_handoff(
    items: &mut Vec<codex_app_server_protocol::ThreadItem>,
    delegated: bool,
) {
    let has_marker = items
        .iter()
        .any(|entry| is_voice_handoff_item(&entry.payload));
    // An evicted marker leaves no reliable order, so hide private items
    // conservatively. A present marker lets earlier typed output survive.
    let mut voice_started = delegated && !has_marker;
    items.retain(|entry| {
        let item = &entry.payload;
        if is_voice_handoff_item(item) {
            voice_started = true;
        }
        !voice_started || !crate::chatwidget::is_private_realtime_agent_item(item)
    });
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ThreadEventAttachment {
    Live,
    ReplayOnly,
    Archived,
    ExternalWriter,
    SignInRequired(codex_protocol::sign_in_required::SignInRequired),
}

#[derive(Debug)]
pub(super) struct ThreadEventStore {
    pub(super) session: Option<ThreadSessionState>,
    pub(super) turns: Arc<Vec<Turn>>,
    pub(super) buffer: VecDeque<ThreadBufferedEvent>,
    /// Requests the server is still waiting on, in arrival order. They leave only through
    /// resolution or cancellation, never through transcript eviction.
    pub(super) unresolved_requests: Vec<ServerRequest>,
    pub(super) attachment_prefix: Option<usize>,
    pub(super) pending_interactive_replay: PendingInteractiveReplayState,
    pub(super) active_turn_id: Option<String>,
    // Replay still needs the current turn's start after it falls out of the event buffer.
    pub(super) evicted_active_turn: Option<Box<Turn>>,
    // Retain the active item even if its start falls out of the bounded replay buffer.
    pub(super) active_reasoning_item: Option<codex_app_server_protocol::ItemStartedNotification>,
    // Lifecycle identity must survive bounded replay-buffer eviction.
    pub(super) latest_turn_id: Option<String>,
    pub(super) pending_interrupt_turn_id: Option<String>,
    pub(super) input_state: Option<ThreadInputState>,
    pub(super) capacity: usize,
    pub(super) buffer_truncated: bool,
    pub(super) deferred_history_page: Option<super::history_pagination::DeferredHistoryPage>,
    pub(super) active: bool,
    /// Output received since deactivation can change the transcript rebuilt on replay.
    pub(super) replay_may_have_output: bool,
    pub(super) buffered_agent_message_delta_bytes: usize,
    delegated_turns: VecDeque<String>,
    recap_progress: recap::RecapProgress,
    pub(super) operations: crate::live_work::operations::Operations,
    pub(super) connection_epoch: ConnectionEpoch,
}

impl ThreadEventStore {
    pub(super) fn event_survives_session_refresh(event: &mut ThreadBufferedEvent) -> bool {
        if let ThreadBufferedEvent::Notification(notification) = event
            && let ServerNotification::ItemCompleted(notification) = notification.as_mut()
            && let ThreadItemPayload::AgentMessage {
                questions: Some(_),
                text,
                ..
            } = &mut notification.item.payload
        {
            // Refreshed turns contain the text; retain only the live question state.
            text.clear();
            return true;
        }
        match event {
            ThreadBufferedEvent::Request(_) => true,
            ThreadBufferedEvent::Notification(notification) => matches!(
                notification.as_ref(),
                ServerNotification::HookStarted(_)
                    | ServerNotification::HookCompleted(_)
                    | ServerNotification::McpServerStatusUpdated(_)
                    | ServerNotification::McpServerOauthLoginCompleted(_)
            ),
            ThreadBufferedEvent::InterruptFailure(failure) => {
                !failure.displayed.load(Ordering::Relaxed)
            }
            ThreadBufferedEvent::HistoryEntryResponse(_)
            | ThreadBufferedEvent::FarmReceipt { .. } => false,
        }
    }

    pub(super) fn new(capacity: usize) -> Self {
        Self {
            session: None,
            turns: Arc::default(),
            buffer: VecDeque::new(),
            unresolved_requests: Vec::new(),
            attachment_prefix: None,
            pending_interactive_replay: PendingInteractiveReplayState::default(),
            active_turn_id: None,
            evicted_active_turn: None,
            active_reasoning_item: None,
            latest_turn_id: None,
            pending_interrupt_turn_id: None,
            input_state: None,
            capacity,
            buffer_truncated: false,
            deferred_history_page: None,
            active: false,
            replay_may_have_output: false,
            buffered_agent_message_delta_bytes: 0,
            delegated_turns: VecDeque::new(),
            recap_progress: recap::RecapProgress::default(),
            operations: crate::live_work::operations::Operations::new(capacity),
            connection_epoch: ConnectionEpoch::default(),
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn new_with_session(
        capacity: usize,
        session: ThreadSessionState,
        turns: Vec<Turn>,
    ) -> Self {
        let mut store = Self::new(capacity);
        store.session = Some(session);
        store.set_turns(turns);
        store
    }

    pub(super) fn set_session(&mut self, session: ThreadSessionState, turns: Vec<Turn>) {
        self.session = Some(session);
        self.set_turns(turns);
    }

    pub(super) fn rebase_buffer_after_session_refresh(&mut self) {
        self.buffer_truncated = false;
        let tail = self
            .attachment_prefix
            .take()
            .map(|prefix| self.buffer.split_off(prefix.min(self.buffer.len())));
        self.buffer.retain_mut(Self::event_survives_session_refresh);
        self.buffered_agent_message_delta_bytes = 0;
        if let Some(tail) = tail {
            let is_status = |event: &ThreadBufferedEvent| {
                matches!(event, ThreadBufferedEvent::Notification(notification)
                    if matches!(notification.as_ref(), ServerNotification::ThreadStatusChanged(_)))
            };
            let newest = tail.iter().rposition(is_status);
            for (index, event) in tail.into_iter().enumerate() {
                if Some(index) == newest || !is_status(&event) {
                    self.push_buffered_event(event);
                }
            }
        }
    }

    pub(super) fn set_turns(&mut self, turns: Vec<Turn>) {
        if let Some(session) = &self.session {
            self.operations.refresh(session.thread_id, &turns);
        }
        self.evicted_active_turn = None;
        if self.active_reasoning_item.as_ref().is_some_and(|started| {
            turns.iter().any(|turn| {
                (turn.id == started.turn_id && turn.status != TurnStatus::InProgress)
                    || (turn.id != started.turn_id && turn.status == TurnStatus::InProgress)
            })
        }) {
            self.active_reasoning_item = None;
        }
        self.recap_progress
            .merge(recap::RecapProgress::from_turns(&turns));
        self.active_turn_id = turns
            .iter()
            .rev()
            .find(|turn| matches!(turn.status, TurnStatus::InProgress))
            .map(|turn| turn.id.clone());
        self.latest_turn_id = turns.last().map(|turn| turn.id.clone());
        self.turns = Arc::new(turns);
    }

    pub(super) fn set_active_turn_id(&mut self, turn_id: String) {
        self.operations.reconcile_turn(Some(turn_id.clone()));
        self.latest_turn_id = Some(turn_id.clone());
        self.active_turn_id = Some(turn_id);
    }

    pub(super) fn push_notification(&mut self, notification: ServerNotification) {
        self.push_notification_inner(Cow::Owned(notification));
    }

    pub(super) fn push_notification_ref(&mut self, notification: &ServerNotification) {
        self.push_notification_inner(Cow::Borrowed(notification));
    }

    pub(super) fn is_realtime_delegated_turn(&self, turn_id: &str) -> bool {
        self.delegated_turns.iter().any(|id| id == turn_id)
            || self.turns.iter().any(|turn| {
                turn.id == turn_id
                    && turn
                        .items
                        .iter()
                        .any(|entry| is_voice_handoff_item(&entry.payload))
            })
    }

    fn push_notification_inner(&mut self, notification: Cow<'_, ServerNotification>) {
        self.operations.notification(notification.as_ref());
        let user_item = match notification.as_ref().native_notification() {
            ServerNotification::ItemStarted(n) => Some((&n.turn_id, &n.item.payload)),
            ServerNotification::ItemCompleted(n) => Some((&n.turn_id, &n.item.payload)),
            _ => None,
        };
        if let Some((turn_id, ThreadItemPayload::UserMessage { content, .. })) = user_item
            && turn_id.len() <= 512
            && crate::chatwidget::realtime_delegation_input(content).is_some()
            && !self.delegated_turns.contains(turn_id)
        {
            self.delegated_turns.push_back(turn_id.clone());
        }
        self.pending_interactive_replay
            .note_server_notification(notification.as_ref().native_notification());
        self.unresolved_requests.retain(|request| {
            self.pending_interactive_replay
                .should_replay_snapshot_request(request)
        });
        match notification.as_ref().native_notification() {
            ServerNotification::TurnStarted(turn) => {
                self.set_active_turn_id(turn.turn.id.clone());
                if self
                    .active_reasoning_item
                    .as_ref()
                    .is_some_and(|started| started.turn_id != turn.turn.id)
                {
                    self.active_reasoning_item = None;
                }
            }
            ServerNotification::TurnCompleted(turn) => {
                if self
                    .active_reasoning_item
                    .as_ref()
                    .is_some_and(|started| started.turn_id == turn.turn.id)
                {
                    self.active_reasoning_item = None;
                }
                if self.active_turn_id.is_none() {
                    self.latest_turn_id = Some(turn.turn.id.clone());
                }
                if matches!(turn.turn.status, TurnStatus::Completed) {
                    self.recap_progress.completed_turns += 1;
                }
                if self.active_turn_id.as_deref() == Some(turn.turn.id.as_str()) {
                    self.clear_active_turn_id();
                }
                if self.pending_interrupt_turn_id.as_deref() == Some(turn.turn.id.as_str()) {
                    self.pending_interrupt_turn_id = None;
                }
            }
            ServerNotification::Error(n)
                if self.active_turn_id.is_none()
                    && !n.will_retry
                    && n.error.codex_error_info
                        == Some(AppServerCodexErrorInfo::MisalignmentPolicyViolation) =>
            {
                self.latest_turn_id = Some(n.turn_id.clone());
            }
            ServerNotification::StreamItemsDiscarded(discarded) => {
                if self.active_reasoning_item.as_ref().is_some_and(|started| {
                    started.turn_id == discarded.turn_id
                        && discarded.item_ids.iter().any(|id| id == started.item.id())
                }) {
                    self.active_reasoning_item = None;
                }
                for turn in Arc::make_mut(&mut self.turns)
                    .iter_mut()
                    .filter(|turn| turn.id == discarded.turn_id)
                {
                    turn.items
                        .retain(|item| !discarded.item_ids.iter().any(|id| id == item.id()));
                }
            }
            ServerNotification::ThreadClosed(_) => {
                self.clear_active_turn_id();
                self.active_reasoning_item = None;
                self.pending_interrupt_turn_id = None;
            }
            ServerNotification::ItemStarted(
                started @ codex_app_server_protocol::ItemStartedNotification {
                    item:
                        codex_app_server_protocol::ThreadItem {
                            payload: ThreadItemPayload::Reasoning { .. },
                            ..
                        },
                    ..
                },
            ) => {
                // Only typed reasoning starts belong in the replay buffer. Decide while
                // the handoff order is known, before bounded eviction can obscure it.
                if self.is_realtime_delegated_turn(&started.turn_id) {
                    return;
                }
                self.active_reasoning_item = Some(started.clone());
            }
            ServerNotification::ItemCompleted(completed)
                if matches!(&completed.item.payload, ThreadItemPayload::Reasoning { .. })
                    && self.active_reasoning_item.as_ref().is_some_and(|started| {
                        started.turn_id == completed.turn_id
                            && started.item.id() == completed.item.id()
                    }) =>
            {
                self.active_reasoning_item = None;
            }
            _ => {}
        }

        // These notifications are either handled before routing or ignored by ChatWidget on
        // replay. In particular, raw response items and realtime audio can carry large payloads,
        // so cloning them into every thread's replay buffer only retains data the TUI cannot use.
        if matches!(
            notification.as_ref().native_notification(),
            ServerNotification::RawResponseItemCompleted(_)
                | ServerNotification::FileChangePatchUpdated(_)
                | ServerNotification::ServerRequestResolved(_)
                | ServerNotification::McpToolCallProgress(_)
                | ServerNotification::ThreadAttachmentUpdated(_)
                | ServerNotification::ThreadPinsUpdated(_)
                | ServerNotification::ThreadRealtimeItemAdded(_)
                | ServerNotification::ThreadRealtimeOutputAudioDelta(_)
                | ServerNotification::ThreadRealtimeSdp(_)
                | ServerNotification::ThreadRealtimeTranscriptDelta(_)
                | ServerNotification::ThreadRealtimeTranscriptDone(_)
                | ServerNotification::CommandExecOutputDelta(_)
                | ServerNotification::ProcessOutputDelta(_)
                | ServerNotification::ProcessExited(_)
        ) {
            return;
        }

        self.push_replay_notification(notification);
        self.trim_delegated_turns();
    }

    fn trim_delegated_turns(&mut self) {
        while self.delegated_turns.len() > self.capacity {
            // Keep an evicted user marker while this turn still has buffered output.
            let stale = self.delegated_turns.iter().position(|turn_id| {
                !self.buffer.iter().any(|event| {
                    matches!(event, ThreadBufferedEvent::Notification(n) if match n.as_ref() {
                        ServerNotification::ItemCompleted(item) => &item.turn_id == turn_id,
                        ServerNotification::AgentMessageDelta(delta) => &delta.turn_id == turn_id,
                        ServerNotification::ReasoningSummaryTextDelta(delta) => &delta.turn_id == turn_id,
                        ServerNotification::ReasoningTextDelta(delta) => &delta.turn_id == turn_id,
                        ServerNotification::ReasoningSummaryPartAdded(part) => &part.turn_id == turn_id,
                        ServerNotification::TurnCompleted(turn) => &turn.turn.id == turn_id,
                        _ => false,
                    })
                })
            });
            self.delegated_turns.remove(stale.unwrap_or(0));
        }
    }

    pub(super) fn push_request(&mut self, request: ServerRequest) {
        self.pending_interactive_replay
            .note_server_request(&request);
        self.unresolved_requests.push(request);
    }

    pub(super) fn pending_replay_requests(&self) -> Vec<ServerRequest> {
        self.unresolved_requests
            .iter()
            .filter(|request| {
                self.pending_interactive_replay
                    .should_replay_snapshot_request(request)
            })
            .cloned()
            .collect()
    }

    pub(super) fn file_change_changes(
        &self,
        turn_id: &str,
        item_id: &str,
    ) -> Option<Vec<codex_app_server_protocol::FileUpdateChange>> {
        file_change_changes(self.buffer.iter(), &self.turns, turn_id, item_id)
    }

    pub(super) fn snapshot(&self) -> ThreadEventSnapshot {
        let mut snapshot = ThreadEventSnapshot {
            session: self.session.clone(),
            delegated_turns: self.delegated_turns.iter().cloned().collect(),
            turns: self.turns.as_ref().clone(),
            // Thread switches replay buffered events into a rebuilt ChatWidget. Only replay
            // interactive prompts that are still pending, or answered approvals/input will reappear.
            events: self
                .buffer
                .iter()
                .filter(|event| match event {
                    ThreadBufferedEvent::Request(request) => self
                        .pending_interactive_replay
                        .should_replay_snapshot_request(request.as_ref()),
                    ThreadBufferedEvent::Notification(_)
                    | ThreadBufferedEvent::HistoryEntryResponse(_)
                    | ThreadBufferedEvent::InterruptFailure(_)
                    | ThreadBufferedEvent::FarmReceipt { .. } => true,
                })
                .cloned()
                .chain(
                    self.unresolved_requests
                        .iter()
                        .filter(|&request| {
                            self.pending_interactive_replay
                                .should_replay_snapshot_request(request)
                        })
                        .map(|request| ThreadBufferedEvent::Request(Box::new(request.clone()))),
                )
                .collect(),
            active_reasoning_item: self.active_reasoning_item.clone(),
            input_state: self.input_state.clone(),
        };
        if let Some(started) = self.evicted_active_turn.as_deref()
            && self.active_turn_id() == Some(started.id.as_str())
            && !snapshot.turns.iter().any(|turn| turn.id == started.id)
        {
            snapshot.turns.push(started.clone());
        }
        if let Some(latest_turn_id) = &self.latest_turn_id {
            replay_filter::omit_resolved_misalignment_errors(&mut snapshot, latest_turn_id);
        }
        let delegated = snapshot
            .turns
            .iter()
            .filter(|turn| {
                turn.items.iter().any(|item| {
                    matches!(&item.payload, ThreadItemPayload::UserMessage { content, .. }
                    if crate::chatwidget::realtime_delegation_input(content).is_some())
                })
            })
            .map(|turn| turn.id.clone())
            .chain(self.delegated_turns.iter().cloned())
            .collect::<std::collections::HashSet<_>>();
        for turn in &mut snapshot.turns {
            hide_private_items_after_voice_handoff(&mut turn.items, delegated.contains(&turn.id));
        }
        let buffered_markers = snapshot
            .events
            .iter()
            .filter_map(|event| match event {
                ThreadBufferedEvent::Notification(notification) => match notification.as_ref() {
                    ServerNotification::ItemStarted(n)
                        if is_voice_handoff_item(&n.item.payload) =>
                    {
                        Some(n.turn_id.clone())
                    }
                    ServerNotification::ItemCompleted(n)
                        if is_voice_handoff_item(&n.item.payload) =>
                    {
                        Some(n.turn_id.clone())
                    }
                    _ => None,
                },
                _ => None,
            })
            .collect::<std::collections::HashSet<_>>();
        let mut voice_started = delegated
            .difference(&buffered_markers)
            .cloned()
            .collect::<std::collections::HashSet<_>>();
        let mut typed_items = self
            .active_reasoning_item
            .iter()
            .map(|started| (started.turn_id.clone(), started.item.id().to_string()))
            .collect::<std::collections::HashSet<_>>();
        snapshot.events.retain_mut(|event| {
            let ThreadBufferedEvent::Notification(notification) = event else {
                return true;
            };
            match notification.as_ref() {
                ServerNotification::ItemStarted(n) if is_voice_handoff_item(&n.item.payload) => {
                    voice_started.insert(n.turn_id.clone());
                }
                ServerNotification::ItemCompleted(n) if is_voice_handoff_item(&n.item.payload) => {
                    voice_started.insert(n.turn_id.clone());
                }
                ServerNotification::ItemStarted(n) => {
                    if let ThreadItemPayload::AgentMessage { id, .. } | ThreadItemPayload::Reasoning { id, .. } =
                        &n.item.payload
                    {
                        let key = (n.turn_id.clone(), id.clone());
                        if voice_started.contains(&n.turn_id) {
                            typed_items.remove(&key);
                            return false;
                        } else {
                            typed_items.insert(key);
                        }
                    }
                }
                _ => {}
            }
            match notification.as_mut() {
                ServerNotification::AgentMessageDelta(n) => {
                    !voice_started.contains(&n.turn_id)
                        || typed_items.contains(&(n.turn_id.clone(), n.item_id.clone()))
                }
                ServerNotification::ReasoningSummaryTextDelta(n) => {
                    !voice_started.contains(&n.turn_id)
                        || typed_items.contains(&(n.turn_id.clone(), n.item_id.clone()))
                }
                ServerNotification::ReasoningTextDelta(n) => {
                    !voice_started.contains(&n.turn_id)
                        || typed_items.contains(&(n.turn_id.clone(), n.item_id.clone()))
                }
                ServerNotification::ReasoningSummaryPartAdded(n) => {
                    !voice_started.contains(&n.turn_id)
                        || typed_items.contains(&(n.turn_id.clone(), n.item_id.clone()))
                }
                ServerNotification::ItemCompleted(n) if voice_started.contains(&n.turn_id) => {
                    matches!(&n.item.payload, ThreadItemPayload::AgentMessage { id, .. } | ThreadItemPayload::Reasoning { id, .. }
                        if typed_items.contains(&(n.turn_id.clone(), id.clone())))
                        || !crate::chatwidget::is_private_realtime_agent_item(&n.item.payload)
                }
                ServerNotification::TurnCompleted(n) if delegated.contains(&n.turn.id) => {
                    hide_private_items_after_voice_handoff(
                        &mut n.turn.items,
                        /*delegated*/ true,
                    );
                    true
                }
                _ => true,
            }
        });
        snapshot
    }

    pub(super) fn recap_progress(&self) -> recap::RecapProgress {
        self.recap_progress
    }

    pub(super) fn merge_recap_progress(&mut self, progress: recap::RecapProgress) {
        self.recap_progress.merge(progress);
    }

    pub(super) fn note_outbound_op<T>(&mut self, op: T)
    where
        T: Into<AppCommand>,
    {
        self.pending_interactive_replay.note_outbound_op(op);
        self.unresolved_requests.retain(|request| {
            self.pending_interactive_replay
                .should_replay_snapshot_request(request)
        });
    }

    pub(super) fn op_can_change_pending_replay_state<T>(op: T) -> bool
    where
        T: Into<AppCommand>,
    {
        PendingInteractiveReplayState::op_can_change_state(op)
    }

    pub(super) fn has_pending_thread_approvals(&self) -> bool {
        self.pending_interactive_replay
            .has_pending_thread_approvals()
    }

    pub(super) fn side_parent_pending_status(&self) -> Option<SideParentStatus> {
        if self
            .pending_interactive_replay
            .has_pending_thread_user_input()
        {
            Some(SideParentStatus::NeedsInput)
        } else if self
            .pending_interactive_replay
            .has_pending_thread_approvals()
        {
            Some(SideParentStatus::NeedsApproval)
        } else {
            None
        }
    }

    pub(super) fn active_turn_id(&self) -> Option<&str> {
        self.active_turn_id.as_deref()
    }

    pub(super) fn clear_active_turn_id(&mut self) {
        self.active_turn_id = None;
        self.operations.reconcile_turn(None);
        self.evicted_active_turn = None;
    }
}

fn turn_id_matches(request_turn_id: &str, candidate_turn_id: &str) -> bool {
    request_turn_id.is_empty() || request_turn_id == candidate_turn_id
}

pub(super) fn file_change_changes<'a>(
    events: impl DoubleEndedIterator<Item = &'a ThreadBufferedEvent>,
    turns: &'a [Turn],
    turn_id: &str,
    item_id: &str,
) -> Option<Vec<codex_app_server_protocol::FileUpdateChange>> {
    let event_items = events.rev().filter_map(|event| {
        let ThreadBufferedEvent::Notification(notification) = event else {
            return None;
        };
        let (candidate_turn_id, item) = match notification.as_ref() {
            ServerNotification::ItemStarted(notification) => {
                (&notification.turn_id, &notification.item.payload)
            }
            ServerNotification::ItemCompleted(notification) => {
                (&notification.turn_id, &notification.item.payload)
            }
            _ => return None,
        };
        turn_id_matches(turn_id, candidate_turn_id).then_some(item)
    });
    event_items
        .chain(
            turns
                .iter()
                .rev()
                .filter(|turn| turn_id_matches(turn_id, &turn.id))
                .flat_map(|turn| turn.item_payloads().rev()),
        )
        .find_map(|item| file_change_item_changes(item, item_id))
}

fn file_change_item_changes(
    item: &ThreadItemPayload,
    item_id: &str,
) -> Option<Vec<codex_app_server_protocol::FileUpdateChange>> {
    match item {
        ThreadItemPayload::FileChange { id, changes, .. } if id == item_id => Some(changes.clone()),
        _ => None,
    }
}

#[derive(Debug)]
pub(super) struct ThreadEventChannel {
    /// Set on backend handoff so a retained channel is detached through its owning session.
    pub(super) backend_id: Option<crate::backend_id::BackendId>,
    pub(super) sender: mpsc::Sender<ThreadBufferedEvent>,
    pub(super) receiver: Option<mpsc::Receiver<ThreadBufferedEvent>>,
    pub(super) store: Arc<Mutex<ThreadEventStore>>,
    attachment: ThreadEventAttachment,
}

impl ThreadEventChannel {
    #[cfg(test)]
    pub(super) fn new(capacity: usize) -> Self {
        Self::for_connection_epoch(capacity, ConnectionEpoch::default())
    }

    pub(super) fn mark_live(&mut self) {
        self.attachment = ThreadEventAttachment::Live;
    }

    pub(super) fn is_archived(&self) -> bool {
        self.attachment == ThreadEventAttachment::Archived
    }

    pub(super) fn mark_archived(&mut self) {
        self.attachment = ThreadEventAttachment::Archived;
    }

    pub(super) fn mark_replay_only(&mut self) {
        self.attachment = ThreadEventAttachment::ReplayOnly;
    }

    pub(super) fn mark_external_writer(&mut self) {
        self.attachment = ThreadEventAttachment::ExternalWriter;
    }

    pub(super) fn attachment(&self) -> ThreadEventAttachment {
        self.attachment.clone()
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn new_with_session(
        capacity: usize,
        session: ThreadSessionState,
        turns: Vec<Turn>,
    ) -> Self {
        let (sender, receiver) = mpsc::channel(capacity);
        Self {
            sender,
            receiver: Some(receiver),
            store: Arc::new(Mutex::new(ThreadEventStore::new_with_session(
                capacity, session, turns,
            ))),
            backend_id: None,
            attachment: ThreadEventAttachment::Live,
        }
    }

    pub(super) fn require_sign_in(
        &mut self,
        required: codex_protocol::sign_in_required::SignInRequired,
    ) {
        self.attachment = ThreadEventAttachment::SignInRequired(required);
    }
}

#[cfg(test)]
mod tests {
    #[path = "live_operations.rs"]
    mod live_operations;

    use super::*;
    use crate::test_support::PathBufExt;
    use crate::test_support::test_path_buf;
    use codex_app_server_protocol::AskForApproval;
    use codex_app_server_protocol::CommandExecutionRequestApprovalParams;
    use codex_app_server_protocol::HookCompletedNotification;
    use codex_app_server_protocol::HookEventName as AppServerHookEventName;
    use codex_app_server_protocol::HookExecutionMode as AppServerHookExecutionMode;
    use codex_app_server_protocol::HookHandlerType as AppServerHookHandlerType;
    use codex_app_server_protocol::HookOutputEntry as AppServerHookOutputEntry;
    use codex_app_server_protocol::HookOutputEntryKind as AppServerHookOutputEntryKind;
    use codex_app_server_protocol::HookRunStatus as AppServerHookRunStatus;
    use codex_app_server_protocol::HookRunSummary as AppServerHookRunSummary;
    use codex_app_server_protocol::HookScope as AppServerHookScope;
    use codex_app_server_protocol::HookStartedNotification;
    use codex_app_server_protocol::ItemCompletedNotification;
    use codex_app_server_protocol::ItemStartedNotification;
    use codex_app_server_protocol::McpToolCallProgressNotification;
    use codex_app_server_protocol::ReasoningSummaryTextDeltaNotification;
    use codex_app_server_protocol::RequestId as AppServerRequestId;
    use codex_app_server_protocol::ThreadAttachmentOperation;
    use codex_app_server_protocol::ThreadAttachmentUpdatedNotification;
    use codex_app_server_protocol::ThreadItem;
    use codex_app_server_protocol::ThreadRealtimeAudioChunk;
    use codex_app_server_protocol::ThreadRealtimeOutputAudioDeltaNotification;
    use codex_app_server_protocol::TurnCompletedNotification;
    use codex_app_server_protocol::TurnStartedNotification;
    use codex_app_server_protocol::UserInput;
    use codex_config::types::ApprovalsReviewer;
    use codex_protocol::models::PermissionProfile;
    use pretty_assertions::assert_eq;
    use std::path::PathBuf;

    fn test_thread_session(thread_id: ThreadId, cwd: PathBuf) -> ThreadSessionState {
        ThreadSessionState {
            openrouter_transport: Default::default(),
            read_only_history: false,
            thread_settings_confirmed: true,
            confirmed_permissions: None,
            is_subagent: false,
            primary_environment_cwd: None,
            daybreak_enabled: false,
            windows_sandbox_host: crate::app::WindowsSandboxHost::Local,
            thread_id,
            forked_from_id: None,
            fork_parent_title: None,
            thread_name: None,
            model: "gpt-test".to_string(),
            model_provider_id: "test-provider".to_string(),
            service_tier: None,
            approval_policy: AskForApproval::Never,
            approvals_reviewer: ApprovalsReviewer::User,
            permission_profile: PermissionProfile::read_only(),
            active_permission_profile: None,
            cwd: cwd.abs().into(),
            runtime_workspace_roots: Vec::new(),
            instruction_source_paths: Vec::new(),
            reasoning_effort: None,
            collaboration_mode: None,
            message_history: None,
            network_proxy: None,
            rollout_path: Some(PathBuf::new()),
        }
    }

    fn test_turn(turn_id: &str, status: TurnStatus, items: Vec<ThreadItemPayload>) -> Turn {
        Turn {
            id: turn_id.to_string(),
            client_turn_id: None,
            root_turn_id: None,
            items_view: codex_app_server_protocol::TurnItemsView::Full,
            items: items.into_iter().map(ThreadItem::untimed).collect(),
            status,
            error: None,
            started_at: None,
            completed_at: None,
            duration_ms: None,
        }
    }

    fn turn_started_notification(thread_id: ThreadId, turn_id: &str) -> ServerNotification {
        ServerNotification::TurnStarted(TurnStartedNotification {
            thread_id: thread_id.to_string(),
            turn: Turn {
                started_at: Some(0),
                ..test_turn(turn_id, TurnStatus::InProgress, Vec::new())
            },
        })
    }

    fn turn_completed_notification(
        thread_id: ThreadId,
        turn_id: &str,
        status: TurnStatus,
    ) -> ServerNotification {
        ServerNotification::TurnCompleted(TurnCompletedNotification {
            thread_id: thread_id.to_string(),
            turn: Turn {
                completed_at: Some(0),
                duration_ms: Some(1),
                ..test_turn(turn_id, status, Vec::new())
            },
        })
    }

    fn hook_started_notification(thread_id: ThreadId, turn_id: &str) -> ServerNotification {
        ServerNotification::HookStarted(HookStartedNotification {
            thread_id: thread_id.to_string(),
            turn_id: Some(turn_id.to_string()),
            run: AppServerHookRunSummary {
                id: "user-prompt-submit:0:/tmp/hooks.json".to_string(),
                event_name: AppServerHookEventName::UserPromptSubmit,
                handler_type: AppServerHookHandlerType::Command,
                execution_mode: AppServerHookExecutionMode::Sync,
                scope: AppServerHookScope::Turn,
                source_path: test_path_buf("/tmp/hooks.json").abs().into(),
                source: codex_app_server_protocol::HookSource::User,
                display_order: 0,
                status: AppServerHookRunStatus::Running,
                status_message: Some("checking go-workflow input policy".to_string()),
                started_at: 1,
                completed_at: None,
                duration_ms: None,
                entries: Vec::new(),
            },
        })
    }

    fn hook_completed_notification(thread_id: ThreadId, turn_id: &str) -> ServerNotification {
        ServerNotification::HookCompleted(HookCompletedNotification {
            thread_id: thread_id.to_string(),
            turn_id: Some(turn_id.to_string()),
            run: AppServerHookRunSummary {
                id: "user-prompt-submit:0:/tmp/hooks.json".to_string(),
                event_name: AppServerHookEventName::UserPromptSubmit,
                handler_type: AppServerHookHandlerType::Command,
                execution_mode: AppServerHookExecutionMode::Sync,
                scope: AppServerHookScope::Turn,
                source_path: test_path_buf("/tmp/hooks.json").abs().into(),
                source: codex_app_server_protocol::HookSource::User,
                display_order: 0,
                status: AppServerHookRunStatus::Stopped,
                status_message: Some("checking go-workflow input policy".to_string()),
                started_at: 1,
                completed_at: Some(11),
                duration_ms: Some(10),
                entries: vec![
                    AppServerHookOutputEntry {
                        kind: AppServerHookOutputEntryKind::Warning,
                        text: "go-workflow must start from PlanMode".to_string(),
                    },
                    AppServerHookOutputEntry {
                        kind: AppServerHookOutputEntryKind::Stop,
                        text: "prompt blocked".to_string(),
                    },
                ],
            },
        })
    }

    fn exec_approval_request(
        thread_id: ThreadId,
        turn_id: &str,
        item_id: &str,
        approval_id: Option<&str>,
    ) -> ServerRequest {
        ServerRequest::CommandExecutionRequestApproval {
            request_id: AppServerRequestId::Integer(1),
            params: CommandExecutionRequestApprovalParams {
                kind: Default::default(),
                thread_id: thread_id.to_string(),
                turn_id: turn_id.to_string(),
                item_id: item_id.to_string(),
                started_at_ms: 0,
                approval_id: approval_id.map(str::to_string),
                environment_id: None,
                reason: Some("needs approval".to_string()),
                network_approval_context: None,
                command: Some("echo hello".to_string()),
                cwd: Some(test_path_buf("/tmp/project").abs().into()),
                command_actions: None,
                additional_permissions: None,
                proposed_execpolicy_amendment: None,
                proposed_network_policy_amendments: None,
                available_decisions: None,
            },
        }
    }

    #[test]
    fn thread_event_store_tracks_active_turn_lifecycle() {
        let mut store = ThreadEventStore::new(/*capacity*/ 8);
        assert_eq!(store.active_turn_id(), None);

        let thread_id = ThreadId::new();
        store.push_notification(turn_started_notification(thread_id, "turn-1"));
        assert_eq!(store.active_turn_id(), Some("turn-1"));

        store.push_notification(turn_completed_notification(
            thread_id,
            "turn-2",
            TurnStatus::Completed,
        ));
        assert_eq!(store.active_turn_id(), Some("turn-1"));

        store.push_notification(turn_completed_notification(
            thread_id,
            "turn-1",
            TurnStatus::Interrupted,
        ));
        assert_eq!(store.active_turn_id(), None);
    }

    #[test]
    fn thread_event_store_preserves_recap_progress_across_replay() {
        let thread_id = ThreadId::new();
        let mut store = ThreadEventStore::new(/*capacity*/ 8);
        store.set_turns(vec![
            test_turn("turn-1", TurnStatus::Completed, Vec::new()),
            test_turn("turn-2", TurnStatus::Failed, Vec::new()),
        ]);
        store.push_notification(turn_completed_notification(
            thread_id,
            "turn-3",
            TurnStatus::Completed,
        ));
        store.push_notification(turn_completed_notification(
            thread_id,
            "turn-4",
            TurnStatus::Interrupted,
        ));
        store.merge_recap_progress(recap::RecapProgress {
            completed_turns: 2,
            last_recapped_turn_count: Some(2),
        });

        assert_eq!(
            store.recap_progress(),
            recap::RecapProgress {
                completed_turns: 2,
                last_recapped_turn_count: Some(2),
            }
        );
    }

    #[test]
    fn thread_event_store_clear_active_turn_id_resets_cached_turn() {
        let mut store = ThreadEventStore::new(/*capacity*/ 8);
        let thread_id = ThreadId::new();
        store.push_notification(turn_started_notification(thread_id, "turn-1"));

        store.clear_active_turn_id();

        assert_eq!(store.active_turn_id(), None);
    }

    #[test]
    fn thread_event_store_skips_large_replay_irrelevant_notifications() {
        let thread_id = ThreadId::new();
        let mut store = ThreadEventStore::new(/*capacity*/ 2);
        store.push_notification(turn_started_notification(thread_id, "turn-1"));
        store.push_request(exec_approval_request(
            thread_id,
            "turn-1",
            "command-approval",
            /*approval_id*/ None,
        ));
        let large_payload = "x".repeat(1024 * 1024);

        for _ in 0..32 {
            store.push_notification_ref(&ServerNotification::ThreadAttachmentUpdated(
                ThreadAttachmentUpdatedNotification {
                    thread_id: thread_id.to_string(),
                    attachment_type: "pullRequest".to_string(),
                    identity_key: "openai/codex#1".to_string(),
                    attachment_id: "attachment-1".to_string(),
                    operation: ThreadAttachmentOperation::Created,
                },
            ));
            store.push_notification_ref(&ServerNotification::McpToolCallProgress(
                McpToolCallProgressNotification {
                    thread_id: thread_id.to_string(),
                    turn_id: "turn-1".to_string(),
                    item_id: "mcp-1".to_string(),
                    message: large_payload.clone(),
                },
            ));
            store.push_notification_ref(&ServerNotification::ThreadRealtimeOutputAudioDelta(
                ThreadRealtimeOutputAudioDeltaNotification {
                    thread_id: thread_id.to_string(),
                    audio: ThreadRealtimeAudioChunk {
                        data: large_payload.clone(),
                        sample_rate: 24_000,
                        num_channels: 1,
                        samples_per_channel: None,
                        item_id: None,
                    },
                },
            ));
        }

        assert_eq!(store.buffer.len(), 1);
        assert_eq!(
            store.pending_replay_requests(),
            vec![exec_approval_request(
                thread_id,
                "turn-1",
                "command-approval",
                /*approval_id*/ None,
            )]
        );
        assert!(store.has_pending_thread_approvals());
        assert_eq!(store.active_turn_id(), Some("turn-1"));
    }

    #[test]
    fn thread_event_store_rebase_preserves_resolved_request_state() {
        let thread_id = ThreadId::new();
        let mut store = ThreadEventStore::new(/*capacity*/ 8);
        store.push_request(exec_approval_request(
            thread_id,
            "turn-approval",
            "call-approval",
            /*approval_id*/ None,
        ));
        store.push_notification(ServerNotification::ServerRequestResolved(
            codex_app_server_protocol::ServerRequestResolvedNotification {
                request_id: AppServerRequestId::Integer(1),
                thread_id: thread_id.to_string(),
            },
        ));

        store.rebase_buffer_after_session_refresh();

        let snapshot = store.snapshot();
        assert!(snapshot.events.is_empty());
        assert_eq!(store.has_pending_thread_approvals(), false);
    }

    #[test]
    fn refresh_retains_live_questions_without_replaying_their_text() {
        let mut expected = serde_json::json!({
            "method": "item/completed", "params": {
                "threadId": "thread", "turnId": "turn", "completedAtMs": 20,
                "contentTokenCount": null,
                "item": {
                    "type": "agentMessage", "id": "question", "text": "already in the snapshot",
                    "startedAtMs": 10, "completedAtMs": 20,
                    "phase": null, "memoryCitation": null, "delivery": null,
                    "questions": [{"title": "Which way?", "options": null}]
                }
            }
        });
        let mut store = ThreadEventStore::new(/*capacity*/ 8);
        store.push_notification(serde_json::from_value(expected.clone()).unwrap());
        store.rebase_buffer_after_session_refresh();
        expected["params"]["item"]["text"] = serde_json::json!("");
        expected["params"]["item"]["moderation"] = serde_json::Value::Null;
        let ThreadBufferedEvent::Notification(actual) = &store.snapshot().events[0] else {
            panic!("missing live question");
        };
        assert_eq!(serde_json::to_value(actual).unwrap(), expected);
    }

    #[test]
    fn thread_event_store_rebase_preserves_hook_notifications() {
        let thread_id = ThreadId::new();
        let mut store = ThreadEventStore::new(/*capacity*/ 8);
        store.push_notification(hook_started_notification(thread_id, "turn-hook"));
        store.push_notification(hook_completed_notification(thread_id, "turn-hook"));

        store.rebase_buffer_after_session_refresh();

        let snapshot = store.snapshot();
        let hook_notifications = snapshot
            .events
            .into_iter()
            .map(|event| match event {
                ThreadBufferedEvent::Notification(notification) => {
                    serde_json::to_value(notification).expect("hook notification should serialize")
                }
                other => panic!("expected buffered hook notification, saw: {other:?}"),
            })
            .collect::<Vec<_>>();
        assert_eq!(
            hook_notifications,
            vec![
                serde_json::to_value(hook_started_notification(thread_id, "turn-hook"))
                    .expect("hook notification should serialize"),
                serde_json::to_value(hook_completed_notification(thread_id, "turn-hook"))
                    .expect("hook notification should serialize"),
            ]
        );
    }

    #[test]
    fn thread_event_store_rebase_preserves_mcp_startup_notifications() {
        let thread_id = ThreadId::new();
        let notification = ServerNotification::McpServerStatusUpdated(
            codex_app_server_protocol::McpServerStatusUpdatedNotification {
                environment_id: None,
                thread_id: Some(thread_id.to_string()),
                name: "sentry".to_string(),
                status: codex_app_server_protocol::McpServerStartupState::Failed,
                duration_ms: None,
                error: Some("sentry is not logged in".to_string()),
                failure_reason: None,
            },
        );
        let mut store = ThreadEventStore::new(/*capacity*/ 8);
        store.push_notification_ref(&notification);

        store.rebase_buffer_after_session_refresh();

        let snapshot = store.snapshot();
        let actual = match snapshot.events.as_slice() {
            [ThreadBufferedEvent::Notification(actual)] => actual,
            other => panic!("expected one buffered MCP notification, saw: {other:?}"),
        };
        assert_eq!(
            serde_json::to_value(actual).expect("MCP notification should serialize"),
            serde_json::to_value(notification).expect("MCP notification should serialize"),
        );
    }

    #[test]
    fn buffered_voice_handoff_retains_only_preexisting_typed_reasoning() {
        let thread_id = ThreadId::new().to_string();
        let turn_id = "mixed-reasoning-turn".to_string();
        let mut store = ThreadEventStore::new(/*capacity*/ 16);
        let typed = ThreadItemPayload::Reasoning {
            id: "typed-reasoning".into(),
            summary: Vec::new(),
            content: Vec::new(),
        };
        store.push_notification(ServerNotification::ItemStarted(
            ItemStartedNotification::new(
                thread_id.clone(),
                turn_id.clone(),
                typed,
                /*started_at_ms*/ 0,
            ),
        ));
        store.push_notification(ServerNotification::ItemStarted(
            ItemStartedNotification::new(
                thread_id.clone(),
                turn_id.clone(),
                ThreadItemPayload::UserMessage {
                    source_response_item_id: None,
                    id: "voice-marker".into(),
                    client_id: None,
                    content: vec![UserInput::Text {
                    text:
                        "<realtime_delegation><input>spoken follow-up</input></realtime_delegation>"
                            .into(),
                    text_elements: Vec::new(),
                }],
                },
                /*started_at_ms*/ 0,
            ),
        ));
        for (id, text) in [
            ("typed-reasoning", "Typed tail"),
            ("private-reasoning", "Private voice reasoning"),
        ] {
            if id == "private-reasoning" {
                store.push_notification(ServerNotification::ItemStarted(
                    ItemStartedNotification::new(
                        thread_id.clone(),
                        turn_id.clone(),
                        ThreadItemPayload::Reasoning {
                            id: id.into(),
                            summary: Vec::new(),
                            content: Vec::new(),
                        },
                        /*started_at_ms*/ 0,
                    ),
                ));
            }
            store.push_notification(ServerNotification::ReasoningSummaryTextDelta(
                ReasoningSummaryTextDeltaNotification {
                    thread_id: thread_id.clone(),
                    turn_id: turn_id.clone(),
                    item_id: id.into(),
                    delta: text.into(),
                    summary_index: 0,
                },
            ));
            store.push_notification(ServerNotification::ItemCompleted(
                ItemCompletedNotification::new(
                    thread_id.clone(),
                    turn_id.clone(),
                    ThreadItemPayload::Reasoning {
                        id: id.into(),
                        summary: vec![text.into()],
                        content: Vec::new(),
                    },
                    /*started_at_ms*/ None,
                    /*completed_at_ms*/ 0,
                ),
            ));
        }

        let retained = store
            .snapshot()
            .events
            .into_iter()
            .filter_map(|event| match event {
                ThreadBufferedEvent::Notification(notification) => match *notification {
                    ServerNotification::ReasoningSummaryTextDelta(n) => Some(n.delta),
                    ServerNotification::ItemCompleted(n) => match n.item.payload {
                        ThreadItemPayload::Reasoning { summary, .. } => Some(summary.join("")),
                        _ => None,
                    },
                    _ => None,
                },
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(retained, vec!["Typed tail", "Typed tail"]);
    }
}
