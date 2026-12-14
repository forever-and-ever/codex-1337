use std::path::Path;

use codex_protocol::ThreadId;
use codex_rollout::QueueReceipts;
use codex_rollout::StateDbHandle;
use codex_rollout::empty_queue_receipts;
use codex_rollout::read_queued_input_receipts;

use super::LocalThreadStore;
use super::live_writer::live_writer_parts;
use crate::MAX_QUEUE_ITEMS;
use crate::ThreadStoreError;
use crate::ThreadStoreResult;

impl LocalThreadStore {
    pub(crate) async fn queued_input_receipts(
        &self,
        thread_id: ThreadId,
    ) -> ThreadStoreResult<QueueReceipts> {
        let _writer = self.live_writer_locks.lock(thread_id).await;
        let (recorder, _, _) = live_writer_parts(self, thread_id).await?;
        if recorder
            .unpersisted_session_meta()
            .await
            .map_err(queue_history_error)?
            .is_some()
        {
            return Ok(empty_queue_receipts());
        }
        read_queued_input_receipts(recorder.rollout_path())
            .await
            .map_err(queue_history_error)
    }

    /// An unloaded row may have a durable receipt and a failed cleanup.
    /// Exclude a concurrent resume from the history check through SQL commit.
    /// For a loaded thread the caller holds the dispatch gate and checks its
    /// live index; pin that writer generation until the edit has finished.
    pub async fn reserve_queue_edit(
        &self,
        thread_id: ThreadId,
        loaded: bool,
        ids: &[String],
    ) -> ThreadStoreResult<impl Send + 'static> {
        let writer = self.live_writer_locks.lock(thread_id).await;
        if loaded {
            let recorders = self.live_recorders.lock().await;
            let entry = recorders
                .get(&thread_id)
                .ok_or(ThreadStoreError::ThreadNotFound { thread_id })?;
            return Ok((None, entry.writer_lock.clone()));
        }
        let owner = self.acquire_writer_lock(thread_id)?;
        let rollout = super::thread_rollout_resolver::resolve_current(self, thread_id)
            .await?
            .ok_or(ThreadStoreError::ThreadNotFound { thread_id })?;
        let receipts = read_queued_input_receipts(&rollout.path)
            .await
            .map_err(queue_history_error)?;
        if let Some(id) = ids.iter().find(|id| receipts.get(id).is_some()) {
            return Err(ThreadStoreError::InvalidRequest {
                message: format!("queued submission was already handled: {id}"),
            });
        }
        Ok((Some(writer), owner))
    }

    /// Revert can discard the only receipt for a queue row whose cleanup failed.
    /// Settle those rows while the caller still holds the old generation's writer lock.
    pub(super) async fn clean_queued_input_before_revert(
        &self,
        state_db: &StateDbHandle,
        thread_id: ThreadId,
        path: &Path,
    ) -> ThreadStoreResult<()> {
        let queue = state_db.thread_queue();
        let pending = queue
            .list_page(thread_id, 0, MAX_QUEUE_ITEMS)
            .await
            .map_err(queue_history_error)?;
        if pending.is_empty() {
            return Ok(());
        }
        let receipts = read_queued_input_receipts(path)
            .await
            .map_err(queue_history_error)?;
        for row in pending {
            if receipts.get(&row.id).is_some() {
                queue
                    .delete(thread_id, &row.id)
                    .await
                    .map_err(queue_history_error)?;
            }
        }
        Ok(())
    }
}

fn queue_history_error(error: impl std::fmt::Display) -> ThreadStoreError {
    ThreadStoreError::Internal {
        message: format!("cannot reconcile durable queued input: {error}"),
    }
}
