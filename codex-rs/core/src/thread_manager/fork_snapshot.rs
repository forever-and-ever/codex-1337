//! Fork boundaries distinguish a copied unfinished turn from a real interruption.

use super::Arc;
use super::CodexResult;
use super::ForkHistory;
use super::ForkPersistence;
use super::InheritedHistoryVisibility;
use super::InitialHistory;
use super::NewThread;
use super::PreparedFork;
use super::ResumedHistory;
use super::StartThreadOptions;
use super::ThreadManager;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForkSnapshot {
    /// Fork a committed prefix ending strictly before the nth user message.
    ///
    /// When `n` is within range, this cuts before that 0-based user-message
    /// boundary. When `n` is out of range and the source thread is currently
    /// mid-turn, this instead cuts before the active turn's opening boundary
    /// so the fork drops the unfinished turn suffix. When `n` is out of range
    /// and the source thread is already at a turn boundary, this returns the
    /// full committed history unchanged.
    TruncateBeforeNthUserMessage(usize),

    /// Fork the current persisted history as if the source thread had been
    /// interrupted now, using the configured model-visible interrupt marker.
    Interrupted,

    /// Close only the copied turn for bookkeeping; the source keeps running.
    /// The caller supplies the side boundary as one appended user message.
    Side,
}

impl ThreadManager {
    pub async fn fork_prepared_thread_with_snapshot(
        &self,
        snapshot: ForkSnapshot,
        options: StartThreadOptions,
        prepared: PreparedFork,
        inherited_history_visibility: InheritedHistoryVisibility,
    ) -> CodexResult<NewThread> {
        let tool_gate_source = Some(prepared.source_thread_id);
        let history = InitialHistory::Resumed(ResumedHistory {
            history_revision: None,
            conversation_id: prepared.source_thread_id,
            history: Arc::clone(&prepared.model_context),
            rollout_path: None,
        });
        let fork_persistence = ForkPersistence::Referenced {
            history_base: prepared.history_base,
            last_inherited_turn_id: prepared.last_inherited_turn_id.clone(),
            inherited_item_count: prepared.model_context.len(),
            inherited_history_visibility,
        };
        let result = Box::pin(self.fork_thread_with_initial_history(
            options,
            ForkHistory {
                snapshot,
                initial_history: history,
                persistence: fork_persistence,
                tool_gate_source,
            },
        ))
        .await;
        drop(prepared);
        result
    }
}
