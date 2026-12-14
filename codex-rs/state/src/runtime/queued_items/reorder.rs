use chrono::Utc;
use codex_protocol::ThreadId;

use super::SqliteQueueStore;
use super::order;
use crate::model::datetime_to_epoch_millis;
use crate::sqlite::SqlitePoolWriteExt;

impl SqliteQueueStore {
    pub async fn reorder(&self, thread_id: ThreadId, ordered_ids: &[String]) -> anyhow::Result<()> {
        let thread_id = thread_id.to_string();
        let mut transaction = self.pool.begin_immediate().await?;
        let (count, high) = sqlx::query_as(
            "SELECT COUNT(*), COALESCE(MAX(queue_order), -1) FROM queued_items WHERE thread_id = ?",
        )
        .bind(&thread_id)
        .fetch_one(transaction.as_mut())
        .await?;
        let mut moves = order::plan(count, high, ordered_ids).ok_or_else(invalid_order)?;
        let now_ms = datetime_to_epoch_millis(Utc::now());
        // The transaction fixes the row set. Each conditional write consumes
        // one original rank; a foreign, missing or repeated ID rolls it all back.
        while let Some(step) = moves.next() {
            let result = sqlx::query(
                "UPDATE queued_items SET queue_order = ?, updated_at_ms = ?
                 WHERE thread_id = ? AND id = ? AND queue_order <= ?",
            )
            .bind(step.rank)
            .bind(now_ms)
            .bind(&thread_id)
            .bind(step.id)
            .bind(step.old_max)
            .execute(transaction.as_mut())
            .await?;
            if result.rows_affected() != 1 {
                return Err(invalid_order().into());
            }
        }
        transaction.commit().await?;
        Ok(())
    }
}

fn invalid_order() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidInput,
        "queue reorder must include every queued submission exactly once",
    )
}
