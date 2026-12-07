use std::collections::BTreeSet;

use anyhow::Result;
use anyhow::ensure;
use codex_protocol::ThreadId;
use sqlx::SqliteTransaction;

use super::StateRuntime;

mod receipts;
use crate::sqlite::SqlitePoolWriteExt;
pub use receipts::ToolGateSkillReceipt;

impl StateRuntime {
    pub async fn activate_tool_gate_skills(
        &self,
        thread: ThreadId,
        skills: &BTreeSet<String>,
    ) -> Result<()> {
        if skills.is_empty() {
            return Ok(());
        }
        let root = thread.to_string();
        let mut tx = self.pool.begin_immediate().await?;
        ensure_node(&mut tx, &root).await?;
        activate_descendants(&mut tx, &root, skills).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Activate a skill in the durable branches of a live ephemeral subtree.
    pub async fn activate_tool_gate_skills_in_branches(
        &self,
        branches: &[ThreadId],
        skills: &BTreeSet<String>,
    ) -> Result<()> {
        if branches.is_empty() || skills.is_empty() {
            return Ok(());
        }
        let mut tx = self.pool.begin_immediate().await?;
        for root in branches {
            // A durable branch may have been deleted while its ephemeral parent is still live.
            activate_descendants(&mut tx, &root.to_string(), skills).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Register a fresh durable child using checked lineage outside of its rollout.
    pub async fn register_tool_gate_child(
        &self,
        parent: Option<ThreadId>,
        child: ThreadId,
        skills_from_ephemeral_ancestors: &BTreeSet<String>,
    ) -> Result<()> {
        ensure!(
            parent != Some(child),
            "a thread cannot inherit tool gates from itself"
        );
        let parent = parent.map(|id| id.to_string());
        let child = child.to_string();
        let mut tx = self.pool.begin_immediate().await?;
        if let Some(parent) = &parent {
            ensure_node(&mut tx, parent).await?;
        }
        sqlx::query(
            "INSERT INTO thread_tool_gate_threads (thread_id, parent_thread_id)
             VALUES (?, ?)",
        )
        .bind(&child)
        .bind(&parent)
        .execute(&mut *tx)
        .await?;
        // An earlier activation is visible to this seed; a later activation sees the edge.
        sqlx::query(
            "INSERT INTO thread_tool_gate_skills (thread_id, skill)
             SELECT ?, skill FROM thread_tool_gate_skills WHERE thread_id = ?",
        )
        .bind(&child)
        .bind(&parent)
        .execute(&mut *tx)
        .await?;
        activate_descendants(&mut tx, &child, skills_from_ephemeral_ancestors).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn tool_gate_skills(&self, thread: ThreadId) -> Result<BTreeSet<String>> {
        read_tool_gate_skills(self.pool.as_ref(), thread).await
    }
}

async fn ensure_node(tx: &mut SqliteTransaction<'_>, thread: &str) -> Result<()> {
    sqlx::query(
        "INSERT INTO thread_tool_gate_threads (thread_id)
         VALUES (?) ON CONFLICT (thread_id) DO NOTHING",
    )
    .bind(thread)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn read_tool_gate_skills<'executor>(
    executor: impl sqlx::SqliteExecutor<'executor>,
    thread: ThreadId,
) -> Result<BTreeSet<String>> {
    let skills =
        sqlx::query_scalar("SELECT skill FROM thread_tool_gate_skills WHERE thread_id = ?")
            .bind(thread.to_string())
            .fetch_all(executor)
            .await?;
    Ok(skills.into_iter().collect())
}

async fn activate_descendants(
    tx: &mut SqliteTransaction<'_>,
    root: &str,
    skills: &BTreeSet<String>,
) -> Result<()> {
    for skill in skills {
        sqlx::query(
            "WITH RECURSIVE descendants(thread_id) AS (
                SELECT thread_id FROM thread_tool_gate_threads WHERE thread_id = ?
                UNION ALL
                SELECT child.thread_id FROM thread_tool_gate_threads AS child
                JOIN descendants AS parent ON child.parent_thread_id = parent.thread_id
             )
             INSERT INTO thread_tool_gate_skills (thread_id, skill)
             SELECT thread_id, ? FROM descendants WHERE true
             ON CONFLICT (thread_id, skill) DO NOTHING",
        )
        .bind(root)
        .bind(skill)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SqliteConfig;
    use crate::runtime::test_support::test_thread_metadata;
    use codex_utils_absolute_path::AbsolutePathBuf;
    use pretty_assertions::assert_eq;

    #[tokio::test]
    async fn tool_gate_lineage_survives_activation_races_restart_and_source_deletion() -> Result<()>
    {
        let home = tempfile::tempdir()?;
        let sqlite =
            SqliteConfig::new_for_testing(AbsolutePathBuf::try_from(home.path().to_path_buf())?);
        let [root, child, concurrent_child, unrelated] = std::array::from_fn(|_| ThreadId::new());
        let state = StateRuntime::init(sqlite.clone(), "test-provider".to_owned()).await?;
        for id in [root, child, concurrent_child, unrelated] {
            state
                .upsert_thread(&test_thread_metadata(
                    home.path(),
                    id,
                    home.path().to_path_buf(),
                ))
                .await?;
        }

        state
            .register_tool_gate_child(Some(root), child, &BTreeSet::new())
            .await?;
        let shopping = BTreeSet::from(["shopping".to_owned()]);
        let papers = BTreeSet::from(["papers".to_owned()]);
        let combined = shopping.union(&papers).cloned().collect::<BTreeSet<_>>();
        let concurrent_seed = BTreeSet::new();
        tokio::try_join!(
            state.activate_tool_gate_skills(root, &shopping),
            state.activate_tool_gate_skills(root, &papers),
            state.register_tool_gate_child(Some(child), concurrent_child, &concurrent_seed),
        )?;
        drop(state);

        let reopened = StateRuntime::init(sqlite.clone(), "test-provider".to_owned()).await?;
        for id in [root, child, concurrent_child] {
            assert_eq!(reopened.tool_gate_skills(id).await?, combined);
        }
        assert_eq!(reopened.tool_gate_skills(unrelated).await?, BTreeSet::new());
        let ephemeral = reopened.observe_tool_gate_skills(root).await?;
        let second_ephemeral = reopened.observe_tool_gate_skills(root).await?;
        drop(second_ephemeral);
        assert!(receipts::has_receipt(&reopened, root));
        let separate = StateRuntime::init(sqlite, "test-provider".to_owned()).await?;
        let late = BTreeSet::from(["late-skill".to_owned()]);
        separate.activate_tool_gate_skills(root, &late).await?;
        separate.delete_thread(root).await?;
        let final_grants = combined.union(&late).cloned().collect::<BTreeSet<_>>();
        assert_eq!(ephemeral.skills().await?, final_grants);
        drop(ephemeral);
        assert!(!receipts::has_receipt(&reopened, root));
        assert!(
            reopened
                .activate_tool_gate_skills(root, &combined)
                .await
                .is_err()
        );
        assert_eq!(reopened.tool_gate_skills(root).await?, BTreeSet::new());
        assert_eq!(
            reopened.tool_gate_skills(concurrent_child).await?,
            final_grants
        );
        Ok(())
    }
}
