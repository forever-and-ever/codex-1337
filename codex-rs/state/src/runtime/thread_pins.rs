use anyhow::Result;
use anyhow::anyhow;
use anyhow::ensure;
use codex_protocol::ThreadId;
use codex_protocol::pins::Pin;
use codex_protocol::pins::PinBoard;
use sqlx::SqliteExecutor;
use sqlx::types::Json;

use super::StateRuntime;
use crate::sqlite::SqlitePoolWriteExt;

impl StateRuntime {
    pub async fn read_pins(&self, thread_id: ThreadId) -> Result<PinBoard> {
        read_pins(self.pool.as_ref(), &thread_id.to_string()).await
    }

    pub async fn set_pin(
        &self,
        thread_id: ThreadId,
        key: &str,
        text: &str,
    ) -> Result<(PinBoard, bool)> {
        let id = thread_id.to_string();
        let mut tx = self.pool.begin_immediate().await?;
        let mut board = read_pins(&mut *tx, &id).await?;
        let changed = board.set(key, text).map_err(|message| anyhow!(message))?;
        if changed {
            // An empty board still owns its revision after deleting its final pin.
            let result = sqlx::query(
                "INSERT INTO thread_pin_boards (thread_id, revision, pins_json)
                 SELECT id, ?, ? FROM threads WHERE id = ?
                 ON CONFLICT (thread_id) DO UPDATE SET
                     revision = excluded.revision, pins_json = excluded.pins_json",
            )
            .bind(board.revision)
            .bind(Json(&board.pins))
            .bind(id)
            .execute(&mut *tx)
            .await?;
            ensure!(
                result.rows_affected() == 1,
                "cannot pin text before thread {thread_id} has durable metadata"
            );
        }
        tx.commit().await?;
        Ok((board, changed))
    }
}

async fn read_pins<'executor>(
    executor: impl SqliteExecutor<'executor>,
    id: &str,
) -> Result<PinBoard> {
    let row: Option<(i64, Json<Vec<Pin>>)> =
        sqlx::query_as("SELECT revision, pins_json FROM thread_pin_boards WHERE thread_id = ?")
            .bind(id)
            .fetch_optional(executor)
            .await?;
    let Some((revision, Json(pins))) = row else {
        return Ok(PinBoard::default());
    };
    let board = PinBoard { revision, pins };
    board
        .validate()
        .map_err(|message| anyhow!("invalid stored pin board for thread {id}: {message}"))?;
    Ok(board)
}

#[cfg(test)]
#[path = "thread_pins_tests.rs"]
mod tests;
