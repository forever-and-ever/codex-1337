use codex_rollout::QueueReceipts;
use codex_rollout::empty_queue_receipts;
use codex_rollout::queue_disposition;

use super::LiveThread;
use crate::LocalThreadStore;
use crate::ThreadStoreError;
use crate::ThreadStoreResult;

impl LiveThread {
    pub async fn queued_input_receipts(&self) -> ThreadStoreResult<QueueReceipts> {
        if let Some(store) = self
            .thread_store
            .as_any()
            .downcast_ref::<LocalThreadStore>()
        {
            return store.queued_input_receipts(self.thread_id).await;
        }
        let history = self.load_history(true).await?;
        let mut receipts = empty_queue_receipts();
        for (receipt, disposition) in history.items.into_iter().filter_map(queue_disposition) {
            if !receipts.record(receipt, disposition) {
                return Err(ThreadStoreError::Internal {
                    message: "conflicting queue disposition".to_owned(),
                });
            }
        }
        Ok(receipts)
    }
}
