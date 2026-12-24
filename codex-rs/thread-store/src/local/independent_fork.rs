//! A promoted chat has to outlive deletion of both its side chat and its parent.

use super::LocalThreadStore;
use super::rollout_lineage::RolloutLineage;
use crate::PreparedFork;
use crate::ThreadStoreError;
use crate::ThreadStoreResult;
use codex_protocol::protocol::HistoryPosition;
use codex_rollout::ReverseJsonlScanner;
use codex_rollout::RolloutItem;
use codex_rollout::ScanOutcome;
use std::io;
use std::sync::Arc;

impl LocalThreadStore {
    /// Copy the frozen branch, not the latest contents of its ancestors. Keep the
    /// source reservation until the last read. No surviving record is a storage edge.
    pub async fn independent_fork_history(
        &self,
        prepared: PreparedFork,
    ) -> ThreadStoreResult<Vec<RolloutItem>> {
        let Some(end) = prepared.history_base else {
            return Ok(Vec::new());
        };
        // The regular fork scan preserves complete records up to its first
        // checkpoint. Only a compacted history needs a second, unbounded pass.
        if !prepared
            .model_context
            .iter()
            .any(|item| matches!(item, RolloutItem::Compacted(_)))
        {
            let mut items = Arc::unwrap_or_clone(prepared.model_context);
            items.retain(|item| !matches!(item, RolloutItem::SessionMeta(_)));
            return Ok(items);
        }
        let lineage = self
            .resolve_rollout_lineage_for_reference(prepared.source_thread_id)
            .await?;
        let items = lineage
            .read_with_fallback(self, |lineage| copy_prefix(lineage, end))
            .await?;
        drop(prepared);
        Ok(items)
    }
}

async fn copy_prefix(
    lineage: RolloutLineage,
    end: HistoryPosition,
) -> ThreadStoreResult<Vec<RolloutItem>> {
    let lineage = lineage.truncate_at(end).await?;
    let (stop, keep_running) = tokio::sync::oneshot::channel::<()>();
    let items = tokio::task::spawn_blocking(move || {
        let mut items = Vec::new();
        for segment in lineage.segments().iter().rev() {
            let end = segment
                .end
                .ok_or_else(|| io::Error::other("unbounded fork segment"))?;
            let file = lineage
                .reads
                .open(&segment.rollout_path, || stop.is_closed())?;
            let mut reader = ReverseJsonlScanner::new_at(file, end.end_byte_offset)?;
            while let Some(record) = reader.scan_next_rollout_line()? {
                if stop.is_closed() {
                    return Err(io::Error::other("fork cancelled"));
                }
                let line = match record {
                    ScanOutcome::Parsed(line) => line,
                    ScanOutcome::Rejected(err) => return Err(io::Error::other(err)),
                };
                if matches!(line.item, RolloutItem::SessionMeta(_)) {
                    break;
                }
                items.push(line.item);
            }
        }
        items.reverse();
        Ok(items)
    })
    .await
    .map_err(|err| ThreadStoreError::Internal {
        message: format!("failed to join fork reader: {err}"),
    })?
    .map_err(|err| ThreadStoreError::Internal {
        message: format!("failed to copy fork history: {err}"),
    })?;
    drop(keep_running);
    Ok(items)
}
