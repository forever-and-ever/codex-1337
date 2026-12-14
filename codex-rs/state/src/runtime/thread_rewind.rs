//! The catalog and the logical thread's rollout pointer share one transaction.

use std::path::Path;
use std::path::PathBuf;

use codex_protocol::ThreadId;
use codex_protocol::protocol::HistoryPosition;
use serde::Deserialize;
use serde::Serialize;
use sqlx::Row;

use super::StateRuntime;
use crate::sqlite::SqlitePoolWriteExt;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RewindPrompt {
    pub rollout_id: ThreadId,
    pub turn_id: String,
    pub item_id: String,
    pub ordinal: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RewindRollout {
    pub id: ThreadId,
    pub path: PathBuf,
    pub history_base: Option<HistoryPosition>,
}

#[derive(Debug)]
pub enum RewindBranch {
    Root(RewindRollout),
    Alternative {
        rollout: RewindRollout,
        fork: RewindFork,
    },
}

impl RewindBranch {
    pub fn rollout(&self) -> &RewindRollout {
        match self {
            Self::Root(rollout) | Self::Alternative { rollout, .. } => rollout,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct RewindFork {
    pub original: RewindPrompt,
    pub replacement: RewindPrompt,
}

#[derive(Debug)]
pub struct RewindBranchRecord {
    pub branch: RewindBranch,
    pub last_used: i64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct RewindPending {
    pub rollout: RewindRollout,
    pub original: RewindPrompt,
}

#[derive(Debug, Default)]
pub struct RewindCatalog {
    pub generation: i64,
    pub pending: Option<RewindPending>,
    /// Admitted versions in immutable creation order; root first.
    pub branches: Vec<RewindBranchRecord>,
}

pub struct RewindWatchTarget {
    pub generation: i64,
    pub offset: u64,
    pub stored_path: PathBuf,
}

mod transition;
use transition::Admission;
use transition::Refusal;
use transition::Watch;

pub type RewindCutover<'a> = transition::Move<&'a RewindRollout, &'a RewindPending, &'a Path>;

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Stale => "stale rewind generation",
            Self::Exhausted => "rewind generation exhausted",
            Self::WrongRoot => "rewind root and catalog presence disagree",
            Self::WrongLeaf => "rewind pending head changed",
        })
    }
}

impl std::error::Error for Refusal {}

#[derive(Debug)]
pub enum RewindCutoverResult {
    Changed,
    Stale,
    Queued,
}

const QUEUED_INPUT: &str = "SELECT EXISTS(SELECT 1 FROM queued_items WHERE thread_id = ?1)
     OR EXISTS(SELECT 1 FROM agent_mail WHERE recipient_thread_id = ?1 AND state = 'pending')";

impl StateRuntime {
    pub async fn has_pending_rewind_input(&self, thread_id: ThreadId) -> anyhow::Result<bool> {
        Ok(sqlx::query_scalar(QUEUED_INPUT)
            .bind(thread_id.to_string())
            .fetch_one(self.thread_queue.pool.as_ref())
            .await?)
    }

    pub async fn read_rewind_catalog(&self, thread_id: ThreadId) -> anyhow::Result<RewindCatalog> {
        let rows = sqlx::query(
            "SELECT c.generation, c.pending_json, b.rollout_id, b.rollout_path, b.history_base_json,
                 b.fork_json, b.creation, b.last_used
             FROM thread_rewind_catalogs c
             LEFT JOIN thread_rewind_branches b ON b.thread_id = c.thread_id
             WHERE c.thread_id = ?
             ORDER BY b.creation",
        )
        .bind(thread_id.to_string())
        .fetch_all(self.pool.as_ref())
        .await?;
        let Some(first) = rows.first() else {
            return Ok(RewindCatalog::default());
        };
        let pending = first
            .try_get::<Option<String>, _>("pending_json")?
            .as_deref()
            .map(serde_json::from_str)
            .transpose()?;
        let generation = first.try_get("generation")?;
        let mut branches = Vec::with_capacity(rows.len());
        for row in rows {
            let rollout = RewindRollout {
                id: ThreadId::try_from(row.try_get::<String, _>("rollout_id")?)?,
                path: PathBuf::from(row.try_get::<String, _>("rollout_path")?),
                history_base: row
                    .try_get::<Option<String>, _>("history_base_json")?
                    .as_deref()
                    .map(serde_json::from_str)
                    .transpose()?,
            };
            let creation: i64 = row.try_get("creation")?;
            let fork_json: Option<String> = row.try_get("fork_json")?;
            let branch = match (creation, fork_json) {
                (0, None) => RewindBranch::Root(rollout),
                (1.., Some(json)) => {
                    let fork: RewindFork = serde_json::from_str(&json)?;
                    anyhow::ensure!(
                        fork.replacement.rollout_id == rollout.id
                            && fork.original.rollout_id != rollout.id,
                        "rewind divergence refers to the wrong rollout"
                    );
                    RewindBranch::Alternative { rollout, fork }
                }
                _ => anyhow::bail!("rewind branch creation order and divergence disagree"),
            };
            branches.push(RewindBranchRecord {
                branch,
                last_used: row.try_get("last_used")?,
            });
        }
        anyhow::ensure!(
            matches!(branches.first(), Some(entry) if matches!(entry.branch, RewindBranch::Root(_))),
            "rewind catalog is missing its root locator"
        );
        Ok(RewindCatalog {
            generation,
            pending,
            branches,
        })
    }

    pub async fn rewind_generation(&self, thread_id: ThreadId) -> anyhow::Result<i64> {
        Ok(
            sqlx::query_scalar("SELECT generation FROM thread_rewind_catalogs WHERE thread_id = ?")
                .bind(thread_id.to_string())
                .fetch_optional(self.pool.as_ref())
                .await?
                .unwrap_or_default(),
        )
    }

    pub async fn rewind_branch_path(
        &self,
        thread_id: ThreadId,
        rollout_id: ThreadId,
    ) -> anyhow::Result<Option<PathBuf>> {
        Ok(sqlx::query_scalar::<_, String>(
            "SELECT rollout_path FROM thread_rewind_branches WHERE thread_id = ? AND rollout_id = ?",
        )
        .bind(thread_id.to_string())
        .bind(rollout_id.to_string())
        .fetch_optional(self.pool.as_ref())
        .await?
        .map(PathBuf::from))
    }

    /// Resolve a trusted immutable lineage bookmark, not a caller-supplied branch selection.
    pub async fn rewind_physical_rollout_path(
        &self,
        rollout_id: ThreadId,
    ) -> anyhow::Result<Option<(ThreadId, PathBuf)>> {
        let entry = sqlx::query_as::<_, (String, String)>(
            "SELECT thread_id, rollout_path FROM thread_rewind_branches WHERE rollout_id = ?",
        )
        .bind(rollout_id.to_string())
        .fetch_optional(self.pool.as_ref())
        .await?;
        entry
            .map(|(thread_id, path)| Ok((ThreadId::try_from(thread_id)?, PathBuf::from(path))))
            .transpose()
    }

    pub async fn rewind_watch(
        &self,
        thread_id: ThreadId,
    ) -> anyhow::Result<Option<RewindWatchTarget>> {
        let watch = sqlx::query_as::<_, (i64, i64, String)>(
            "SELECT c.generation, c.watch_offset, t.rollout_path FROM thread_rewind_catalogs c
             JOIN threads t ON t.id = c.thread_id
             WHERE c.thread_id = ? AND c.watch_offset IS NOT NULL",
        )
        .bind(thread_id.to_string())
        .fetch_optional(self.pool.as_ref())
        .await?;
        watch
            .map(|(generation, offset, path)| {
                Ok(RewindWatchTarget {
                    generation,
                    offset: u64::try_from(offset)?,
                    stored_path: PathBuf::from(path),
                })
            })
            .transpose()
    }

    pub async fn has_rewind_catalog(&self, thread_id: ThreadId) -> anyhow::Result<bool> {
        Ok(sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM thread_rewind_catalogs WHERE thread_id = ?)",
        )
        .bind(thread_id.to_string())
        .fetch_one(self.pool.as_ref())
        .await?)
    }

    pub async fn cutover_rewind_head(
        &self,
        thread_id: ThreadId,
        expected_path: &Path,
        expected_generation: i64,
        cutover: RewindCutover<'_>,
    ) -> anyhow::Result<RewindCutoverResult> {
        let id = thread_id.to_string();
        // Reserve the durable input inbox before changing history. Producers in other runtimes
        // cannot slip an accepted item between this check and the state transaction.
        let mut queue = self.thread_queue.pool.begin_immediate().await?;
        if sqlx::query_scalar::<_, bool>(QUEUED_INPUT)
            .bind(&id)
            .fetch_one(&mut *queue)
            .await?
        {
            return Ok(RewindCutoverResult::Queued);
        }
        let mut tx = self.pool.begin_immediate().await?;
        let generation = sqlx::query_scalar::<_, i64>(
            "SELECT generation FROM thread_rewind_catalogs WHERE thread_id = ?",
        )
        .bind(&id)
        .fetch_optional(&mut *tx)
        .await?;
        let transition::Switch { next, root, watch } =
            match cutover.plan(generation, expected_generation) {
                Err(Refusal::Stale) => return Ok(RewindCutoverResult::Stale),
                result => result?,
            };
        let (path, pending, watch_offset) = match watch {
            Watch::Edit(edit) => (
                edit.rollout.path.as_path(),
                Some(serde_json::to_string(edit)?),
                Some(0),
            ),
            Watch::Visit(path, offset) => (path, None, offset),
        };
        let updated = sqlx::query(
            "UPDATE threads SET rollout_path = ? WHERE id = ? AND rollout_path = ? AND archived = 0",
        )
        .bind(path.to_str().ok_or_else(|| anyhow::anyhow!("invalid rewind rollout path"))?)
        .bind(&id)
        .bind(expected_path.to_str().ok_or_else(|| anyhow::anyhow!("invalid current rollout path"))?)
        .execute(&mut *tx)
        .await?;
        if updated.rows_affected() != 1 {
            return Ok(RewindCutoverResult::Stale);
        }
        sqlx::query(
            "INSERT INTO thread_rewind_catalogs (thread_id, generation, pending_json, watch_offset) VALUES (?, ?, ?, ?)
             ON CONFLICT(thread_id) DO UPDATE SET generation = excluded.generation,
              pending_json = excluded.pending_json, watch_offset = excluded.watch_offset",
        )
        .bind(&id)
        .bind(next)
        .bind(pending)
        .bind(watch_offset.map(i64::try_from).transpose()?)
        .execute(&mut *tx)
        .await?;
        if let Some(root) = root {
            insert_branch(&mut tx, &id, root, 0, None).await?;
        }
        tx.commit().await?;
        Ok(RewindCutoverResult::Changed)
    }

    /// Records physical user-input evidence confirmed by the local writer.
    pub async fn record_rewind_prompt(
        &self,
        thread_id: ThreadId,
        watch: &RewindWatchTarget,
        prompt: RewindPrompt,
    ) -> anyhow::Result<bool> {
        let id = thread_id.to_string();
        let mut tx = self.pool.begin_immediate().await?;
        let row = sqlx::query(
            "SELECT c.generation, c.pending_json FROM thread_rewind_catalogs c
             JOIN threads t ON t.id = c.thread_id
             WHERE c.thread_id = ? AND c.generation = ? AND t.rollout_path = ? AND c.watch_offset IS NOT NULL",
        )
        .bind(&id)
        .bind(watch.generation)
        .bind(
            watch
                .stored_path
                .to_str()
                .ok_or_else(|| anyhow::anyhow!("invalid watched rollout path"))?,
        )
        .fetch_optional(&mut *tx)
        .await?;
        let Some(row) = row else { return Ok(false) };
        let generation = row.try_get::<i64, _>("generation")?;
        let pending = row
            .try_get::<Option<String>, _>("pending_json")?
            .map(|raw| serde_json::from_str::<RewindPending>(&raw))
            .transpose()?
            .map(|edit| (edit.rollout.id.as_u128(), edit));
        let (next, admission) = match transition::observe(
            generation,
            watch.generation,
            prompt.rollout_id.as_u128(),
            pending,
        ) {
            Err(Refusal::Stale) => return Ok(false),
            result => result?,
        };
        if let Admission::Publish(pending) = admission {
            insert_branch(
                &mut tx,
                &id,
                &pending.rollout,
                next,
                Some(RewindFork {
                    original: pending.original,
                    replacement: prompt,
                }),
            )
            .await?;
        } else {
            let updated = sqlx::query(
                "UPDATE thread_rewind_branches SET last_used = ?
                 WHERE thread_id = ? AND rollout_id = ?
                   AND last_used < (SELECT MAX(last_used) FROM thread_rewind_branches WHERE thread_id = ?)",
            )
            .bind(next)
            .bind(&id)
            .bind(prompt.rollout_id.to_string())
            .bind(&id)
            .execute(&mut *tx)
            .await?;
            if updated.rows_affected() == 0 {
                return Ok(false);
            }
        }
        sqlx::query(
            "UPDATE thread_rewind_catalogs SET generation = ?, pending_json = NULL, watch_offset = NULL WHERE thread_id = ?",
        )
        .bind(next)
        .bind(&id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(true)
    }
}

async fn insert_branch(
    conn: &mut sqlx::SqliteConnection,
    thread_id: &str,
    rollout: &RewindRollout,
    generation: i64,
    fork: Option<RewindFork>,
) -> anyhow::Result<()> {
    let history_base = rollout
        .history_base
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    let fork = fork.as_ref().map(serde_json::to_string).transpose()?;
    sqlx::query(
        "INSERT INTO thread_rewind_branches
         (thread_id, rollout_id, rollout_path, history_base_json, fork_json, creation, last_used)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(thread_id)
    .bind(rollout.id.to_string())
    .bind(
        rollout
            .path
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("invalid branch rollout path"))?,
    )
    .bind(history_base)
    .bind(fork)
    .bind(generation)
    .bind(generation)
    .execute(conn)
    .await?;
    Ok(())
}
