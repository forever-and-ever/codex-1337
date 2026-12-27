//! Accounts for resident MAv2 children and unloads exact idle runtimes while preserving their state.
//! A live limit belongs to this tree. Changes and reservations share the same lock.

use super::LocalAgentControl;
use super::LocalAgentRuntime;
use super::runtime::AgentTreeMembership;
use crate::agent::AgentStatus;
use crate::codex_thread::CodexThread;
use crate::config::Config;
use crate::thread_manager::ThreadManagerState;
use codex_protocol::ThreadId;
use codex_protocol::error::AgentErrorContext;
use codex_protocol::error::CodexErr;
use codex_protocol::error::CodexErrorDetails;
use codex_protocol::error::Result as CodexResult;
use codex_protocol::protocol::MultiAgentVersion;
use codex_protocol::protocol::SessionSource;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use tracing::warn;

/// The result of trying to unload one exact MAv2 child runtime.
#[derive(Debug, PartialEq, Eq)]
pub enum ThreadEvictionOutcome {
    /// Work or another teardown owns the runtime; retry later.
    Busy,
    /// Another lock owner prevented a nonblocking eligibility decision.
    Contended,
    /// This operation stopped and removed the runtime.
    Evicted,
    /// The runtime was removed or replaced; leave its replacement alone.
    NotCurrent,
}

/// Controls whether an idle child may discard state that cannot be restored from history.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ThreadEvictionPolicy {
    /// Existing explicit unload and capacity management behavior.
    Standard,
    /// Automatic observers are still attached and have not released this session.
    PreserveSessionState,
}

impl ThreadManagerState {
    pub(crate) async fn try_evict_v2_thread(
        self: &Arc<Self>,
        thread: Arc<CodexThread>,
        membership: &AgentTreeMembership,
        policy: ThreadEvictionPolicy,
    ) -> CodexResult<ThreadEvictionOutcome> {
        let Some(eligibility) = thread.idle_close_eligibility(std::time::Duration::ZERO) else {
            return Ok(ThreadEvictionOutcome::Busy);
        };
        self.evict_idle_v2(thread, membership, eligibility, policy)
            .await
    }
}

#[derive(Default)]
pub(super) struct V2Residency {
    state: Mutex<V2ResidencyState>,
}

#[derive(Default)]
struct V2ResidencyState {
    residents: VecDeque<ThreadId>,
    // One entry per reservation. Concurrent reloads may target the same worker.
    pending: Vec<ThreadId>,
    limit_override: Option<usize>,
}

impl V2ResidencyState {
    fn occupied_slots(&self) -> usize {
        self.residents.len() + self.pending.len()
    }

    fn check_limit(&self, limit: usize) -> Result<(), String> {
        let occupied = self.occupied_slots();
        if limit < occupied {
            return Err(format!(
                "The limit must be at least {occupied} to cover loaded and pending subagents, including idle workers."
            ));
        }
        Ok(())
    }
}

pub(crate) struct V2ResidencySlot {
    residency: Arc<V2Residency>,
    thread_id: ThreadId,
    committed: bool,
}

impl V2ResidencySlot {
    pub(super) fn commit(mut self) {
        self.committed = true;
    }
}

impl Drop for V2ResidencySlot {
    fn drop(&mut self) {
        let mut state = self.residency.state();
        if let Some(index) = state.pending.iter().position(|id| *id == self.thread_id) {
            state.pending.swap_remove(index);
        }
        if self.committed {
            touch_resident(&mut state.residents, self.thread_id);
        }
    }
}

impl LocalAgentControl {
    pub(super) async fn reserve_v2_residency_slot(
        &self,
        state: &Arc<ThreadManagerState>,
        config: &Config,
        membership: &AgentTreeMembership,
        thread_id: ThreadId,
    ) -> CodexResult<V2ResidencySlot> {
        let capacity = config
            .effective_agent_max_threads(MultiAgentVersion::V2)
            .unwrap_or(usize::MAX);
        Arc::clone(&self.runtime.residency)
            .reserve_slot(state, capacity, membership, thread_id)
            .await
    }
}

impl LocalAgentRuntime {
    pub(crate) fn forget_v2_residency(&self, thread_id: ThreadId) {
        self.residency.remove(thread_id);
    }

    pub(crate) fn supports_subagent_limit_update(&self) -> bool {
        // Only a local controller initializes the execution limit at startup.
        self.agent_execution_limiter.configured_limit().is_some()
    }

    pub(crate) fn subagent_limit_override(&self) -> Option<usize> {
        self.residency.state().limit_override
    }

    pub(crate) fn subagent_limit(
        &self,
        config: &Config,
        version: MultiAgentVersion,
    ) -> Option<usize> {
        match version {
            MultiAgentVersion::Disabled | MultiAgentVersion::V1 => {
                config.effective_agent_max_threads(version)
            }
            MultiAgentVersion::V2 | MultiAgentVersion::V3 => self
                .subagent_limit_override()
                .or_else(|| config.effective_agent_max_threads(version)),
        }
    }

    pub(crate) fn check_subagent_limit(&self, limit: usize) -> Result<(), String> {
        self.residency.state().check_limit(limit)
    }

    pub(crate) fn set_subagent_limit(&self, limit: usize) -> Result<(), String> {
        let mut state = self.residency.state();
        state.check_limit(limit)?;
        state.limit_override = Some(limit);
        Ok(())
    }

    /// Pins and touches the registered runtime without waiting for unrelated eviction.
    pub(super) fn touch_v2_recipient(&self, thread: &CodexThread) {
        if thread.is_resident_worker() {
            self.residency.touch(thread.session.thread_id);
        }
    }

    pub(crate) async fn pin_v2_residency(
        &self,
        thread: &CodexThread,
    ) -> CodexResult<Option<tokio::sync::OwnedRwLockReadGuard<()>>> {
        if !thread.is_resident_worker() {
            return Ok(None);
        }
        let guard = Arc::clone(&thread.residency_gate).read_owned().await;
        let thread_id = thread.session.thread_id;
        let manager = self.upgrade()?;
        let threads = manager.threads.read().await;
        if !threads
            .get(&thread_id)
            .is_some_and(|current| std::ptr::eq(thread, current.as_ref()))
        {
            return Err(CodexErr::ThreadNotFound(thread_id));
        }
        self.touch_v2_recipient(thread);
        Ok(Some(guard))
    }
}

impl V2Residency {
    fn state(&self) -> MutexGuard<'_, V2ResidencyState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    async fn reserve_slot(
        self: Arc<Self>,
        manager: &Arc<ThreadManagerState>,
        configured_capacity: usize,
        membership: &AgentTreeMembership,
        thread_id: ThreadId,
    ) -> CodexResult<V2ResidencySlot> {
        let mut can_evict = true;
        loop {
            {
                let mut state = self.state();
                let max_threads = state.limit_override.unwrap_or(configured_capacity);
                if state.occupied_slots() < max_threads {
                    state.pending.push(thread_id);
                    return Ok(V2ResidencySlot {
                        residency: Arc::clone(&self),
                        thread_id,
                        committed: false,
                    });
                }
                if !can_evict {
                    return Err(CodexErr::new(CodexErrorDetails::AgentLimitReached {
                        max_threads,
                    })
                    .with_agent_context(AgentErrorContext::ResidencyCapacity));
                }
            }
            // Recheck even if no worker could be unloaded. The limit or
            // occupancy may have changed while we waited.
            can_evict = self
                .try_unload_one_resident(manager, membership, thread_id)
                .await;
        }
    }

    async fn try_unload_one_resident(
        self: &Arc<Self>,
        manager: &Arc<ThreadManagerState>,
        membership: &AgentTreeMembership,
        thread_id: ThreadId,
    ) -> bool {
        // Keep shutting-down workers counted until removal. Each runtime's write guard
        // excludes delivery and competing evictions without blocking unrelated workers.
        let candidates = self.state().residents.clone();
        for candidate_thread_id in candidates {
            if candidate_thread_id == thread_id {
                continue;
            }
            let candidate_thread = {
                let threads = manager.threads.read().await;
                match threads.get(&candidate_thread_id) {
                    Some(thread) if thread.is_resident_worker() => Arc::clone(thread),
                    Some(_) | None => {
                        // A reload cannot publish between the lookup and stale-entry removal.
                        self.remove(candidate_thread_id);
                        return true;
                    }
                }
            };
            // Resumed ancestors can stay PendingInit indefinitely without a turn of their own.
            if !candidate_thread.session.is_resumed
                && matches!(
                    candidate_thread.agent_status().await,
                    AgentStatus::PendingInit
                )
            {
                continue;
            }
            match manager
                .try_evict_v2_thread(candidate_thread, membership, ThreadEvictionPolicy::Standard)
                .await
            {
                Ok(ThreadEvictionOutcome::Evicted | ThreadEvictionOutcome::NotCurrent) => {
                    return true;
                }
                Ok(ThreadEvictionOutcome::Busy | ThreadEvictionOutcome::Contended) => {}
                Err(err) => warn!("v2 resident eviction failed: {err}"),
            }
        }
        false
    }

    fn touch(&self, thread_id: ThreadId) {
        let mut state = self.state();
        // A delivery can pin a published worker before its spawn or reload
        // finishes. Its reservation already counts it and protects it from eviction.
        if !state.pending.contains(&thread_id) {
            touch_resident(&mut state.residents, thread_id);
        }
    }

    pub(super) fn remove(&self, thread_id: ThreadId) {
        self.state()
            .residents
            .retain(|resident_thread_id| *resident_thread_id != thread_id);
    }
}

fn touch_resident(residents: &mut VecDeque<ThreadId>, thread_id: ThreadId) {
    residents.retain(|resident_thread_id| *resident_thread_id != thread_id);
    residents.push_back(thread_id);
}

impl CodexThread {
    /// Timed unload and capacity eviction must retain the same worker state.
    pub fn is_resident_worker(&self) -> bool {
        self.multi_agent_version()
            .is_some_and(MultiAgentVersion::uses_v2_runtime)
            && is_v2_resident_session_source(&self.session_source)
    }
}

pub(super) fn is_v2_resident_session_source(session_source: &SessionSource) -> bool {
    matches!(session_source, SessionSource::SubAgent(_))
}

#[cfg(test)]
#[path = "residency_tests.rs"]
mod tests;
