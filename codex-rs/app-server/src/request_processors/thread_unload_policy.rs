//! Explicit release and timed eviction share one admission fence and teardown.
use super::ListenerTaskContext;
use super::ThreadRequestProcessor;
use crate::error_code::internal_error;
use crate::error_code::invalid_request;
use crate::outgoing_message::ConnectionId;
use crate::thread_state::SubscriberActivity;
use crate::thread_state::ThreadState;
use crate::thread_state::Unload;
use crate::thread_state::UnloadBlock;
use codex_app_server_protocol::JSONRPCErrorError;
use codex_app_server_protocol::ServerNotification;
use codex_app_server_protocol::ThreadClosedNotification;
use codex_app_server_protocol::ThreadStatus;
use codex_core::CodexThread;
use codex_core::ThreadEvictionOutcome;
use codex_core::runtime_holds::RuntimeActivity;
use codex_protocol::ThreadId;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;
use tokio::sync::Mutex;
use tokio::sync::watch;
use tracing::warn;

const CONTENTION_BACKOFF: Duration = Duration::from_secs(1);

enum Wake {
    Deadline,
    Activity,
    ContendedUntil(Instant),
}
enum Observation {
    Live {
        activity: watch::Receiver<RuntimeActivity>,
        status: watch::Receiver<ThreadStatus>,
    },
    Relay,
}
pub(super) struct UnloadingState {
    delay: Duration,
    subscribers: watch::Receiver<SubscriberActivity>,
    runtime: Observation,
    wake: Wake,
}
impl UnloadingState {
    pub(super) fn new(
        delay: Duration,
        subscribers: watch::Receiver<SubscriberActivity>,
        activity: watch::Receiver<RuntimeActivity>,
        status: watch::Receiver<ThreadStatus>,
    ) -> Self {
        Self {
            delay,
            subscribers,
            runtime: Observation::Live { activity, status },
            wake: Wake::Deadline,
        }
    }
    fn target(&self) -> Option<Instant> {
        let SubscriberActivity::Detached { since } = *self.subscribers.borrow() else {
            return None;
        };
        let quiet = match &self.runtime {
            Observation::Live { activity, .. } => match *activity.borrow() {
                RuntimeActivity::Quiet { since, .. } => since,
                RuntimeActivity::Held { .. }
                | RuntimeActivity::RewindReserved { .. }
                | RuntimeActivity::Closing => return None,
            },
            Observation::Relay => since,
        };
        since.max(quiet).checked_add(self.delay)
    }
    pub(super) fn should_unload_now(&self) -> bool {
        self.target().is_some_and(|target| target <= Instant::now())
    }
    pub(super) fn defer_until_activity(&mut self) {
        self.wake = Wake::Activity;
    }
    pub(super) fn defer_contention(&mut self) {
        self.wake = Wake::ContendedUntil(Instant::now() + CONTENTION_BACKOFF);
    }
    pub(super) fn observe_relay(&mut self) {
        self.runtime = Observation::Relay;
        self.wake = Wake::Deadline;
    }
    pub(super) async fn wait_for_unloading_trigger(&mut self) -> bool {
        loop {
            let target = match self.wake {
                Wake::Deadline => self.target(),
                Wake::Activity => None,
                Wake::ContendedUntil(retry) => self.target().map(|target| target.max(retry)),
            };
            let timer = async {
                if let Some(target) = target {
                    tokio::time::sleep_until(target.into()).await;
                } else {
                    futures::future::pending::<()>().await;
                }
            };
            tokio::select! {
                () = timer => return true,
                changed = self.subscribers.changed() => { if changed.is_err() { return false; } }
                changed = async {
                    match &mut self.runtime {
                        Observation::Live { activity, status } => tokio::select! {
                            changed = activity.changed() => changed,
                            changed = status.changed() => changed,
                        },
                        Observation::Relay => futures::future::pending().await,
                    }
                } => { if changed.is_err() { return false; } }
            }
            if matches!(self.wake, Wake::Activity) {
                self.wake = Wake::Deadline;
            }
        }
    }
}

/// Registration can arrive out of order for nested workers. Resolve the
/// path from core, then sample the connection's open views under one lock.
pub(super) async fn ancestor_views(
    thread: &CodexThread,
    parent: Option<ThreadId>,
) -> Vec<ThreadId> {
    let mut ancestors = Vec::from_iter(parent);
    if let Some(path) = thread.session_source().get_agent_path()
        && let Some((mut ancestor, _)) = path.rsplit_once('/')
    {
        while let Some((next, _)) = ancestor.rsplit_once('/')
            && !next.is_empty()
        {
            if let Ok(id) = thread.resolve_agent_reference(next).await {
                ancestors.push(id);
            }
            ancestor = next;
        }
    }
    ancestors
}

pub(super) fn idle_outcome(block: UnloadBlock) -> ThreadEvictionOutcome {
    match block {
        UnloadBlock::Contended => ThreadEvictionOutcome::Contended,
        UnloadBlock::Viewed | UnloadBlock::Busy => ThreadEvictionOutcome::Busy,
    }
}

impl ThreadRequestProcessor {
    pub(crate) async fn thread_unload(
        &self,
        caller: ConnectionId,
        id: &str,
    ) -> Result<ThreadId, JSONRPCErrorError> {
        let (thread_id, thread) = self.load_thread(id).await?;
        let guard = self
            .thread_state_manager
            .lock_runtime_change(thread_id)
            .await;
        let state = self.thread_state_manager.thread_state(thread_id).await;
        let generation = {
            let state = state.lock().await;
            if !state.listener_matches(&thread) {
                return Err(invalid_request(
                    "Chat changed while unloading. Refresh Agents and try again.",
                ));
            }
            state.listener_generation
        };
        // Starting a thread reserves a path before there is a saved chat.
        // Never materialize a blank chat just to produce a handoff receipt.
        let Some(path) = thread.rollout_path() else {
            return Err(invalid_request("Only saved chats can be unloaded."));
        };
        if codex_rollout::existing_rollout_path(&path).await.is_none() {
            return Err(invalid_request("No saved chat to unload."));
        }
        let context = self.listener_task_context();
        let result = begin_idle_unload(
            &context,
            thread_id,
            Arc::clone(&thread),
            state,
            generation,
            Unload::Requested(caller),
            guard,
        )
        .await;
        match result {
            Ok(ThreadEvictionOutcome::Evicted) => {
                if !thread.writer_released() {
                    return Err(internal_error(
                        "Chat stopped, but saving it could not be confirmed.",
                    ));
                }
                Ok(thread_id)
            }
            Err(UnloadBlock::Viewed) => Err(invalid_request(
                "Close this chat in the other window first.",
            )),
            Ok(ThreadEvictionOutcome::Contended) | Err(UnloadBlock::Contended) => Err(
                invalid_request("Chat state is changing. Try unloading again."),
            ),
            Ok(ThreadEvictionOutcome::NotCurrent) => Err(invalid_request(
                "Chat changed while unloading. Refresh Agents and try again.",
            )),
            Ok(ThreadEvictionOutcome::Busy) | Err(UnloadBlock::Busy) => {
                let reason = if thread.has_active_turn().await {
                    "Wait for the turn to finish or interrupt it before unloading."
                } else if self.alarms.held(thread_id) {
                    "Disarm this chat’s alarms before unloading."
                } else if !thread.list_background_terminals().await.is_empty() {
                    "Background terminals are running. Wait for them or use /stop before unloading."
                } else {
                    "This chat still has pending work. Try unloading again when it finishes."
                };
                Err(invalid_request(reason))
            }
        }
    }
}

pub(super) async fn begin_idle_unload(
    context: &ListenerTaskContext,
    thread_id: ThreadId,
    thread: Arc<CodexThread>,
    state: Arc<Mutex<ThreadState>>,
    generation: u64,
    cause: Unload,
    resume_guard: tokio::sync::OwnedMutexGuard<()>,
) -> Result<ThreadEvictionOutcome, UnloadBlock> {
    let eligibility = context
        .thread_state_manager
        .try_unload_ticket(thread_id, &thread, cause)?;
    let marker = watch::channel(()).0;
    {
        let mut pending = context.pending_thread_unloads.lock().await;
        if pending.contains_key(&thread_id) {
            return Err(UnloadBlock::Busy);
        }
        pending.insert(thread_id, marker.clone());
    }
    let context = context.clone();
    // Publish and transfer ownership without a cancellation point. Dropping
    // the RPC or listener detaches the task, never the runtime-change guard.
    let cleanup = tokio::spawn(async move {
        let _resume_guard = resume_guard;
        let outcome = match context
            .thread_manager
            .try_idle_close(thread, eligibility)
            .await
        {
            Ok(outcome) => outcome,
            Err(error) => {
                warn!("failed to idle-close thread {thread_id}: {error}");
                ThreadEvictionOutcome::Busy
            }
        };
        if matches!(
            outcome,
            ThreadEvictionOutcome::Evicted | ThreadEvictionOutcome::NotCurrent
        ) {
            if outcome == ThreadEvictionOutcome::Evicted
                && let Unload::Requested(caller) = cause
            {
                context
                    .thread_state_manager
                    .unsubscribe_connection_from_thread(thread_id, caller)
                    .await;
            }
            let removed = context
                .thread_state_manager
                .remove_unsubscribed_listener(thread_id, &state, generation)
                .await;
            if removed && outcome == ThreadEvictionOutcome::Evicted {
                context
                    .outgoing
                    .cancel_requests_for_thread(thread_id, None)
                    .await;
                context
                    .thread_watch_manager
                    .remove_thread(&thread_id.to_string())
                    .await;
                context
                    .outgoing
                    .send_server_notification(ServerNotification::ThreadClosed(
                        ThreadClosedNotification {
                            thread_id: thread_id.to_string(),
                        },
                    ))
                    .await;
            }
        }
        let mut pending = context.pending_thread_unloads.lock().await;
        if pending
            .get(&thread_id)
            .is_some_and(|current| current.same_channel(&marker))
        {
            pending.remove(&thread_id);
        }
        outcome
    });
    cleanup.await.map_err(|_| UnloadBlock::Busy)
}
