use std::collections::BTreeSet;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::PoisonError;

use anyhow::Context;
use anyhow::Result;
use codex_protocol::ThreadId;
use sqlx::SqliteTransaction;

use super::read_tool_gate_skills;
use crate::StateRuntime;
use crate::sqlite::SqlitePoolWriteExt;

#[derive(Clone, PartialEq, Eq, Hash)]
struct Anchor {
    database: PathBuf,
    thread: ThreadId,
}

#[derive(Default)]
struct HeldGrants {
    receipts: usize,
    skills: BTreeSet<String>,
}

// Multiple runtimes in one process may use the same database. A live receipt
// has no on-disk identity and cannot observe a deletion by another process.
static LIVE_RECEIPTS: LazyLock<Mutex<HashMap<Anchor, HeldGrants>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub struct ToolGateSkillReceipt {
    anchor: Anchor,
    state: Arc<StateRuntime>,
}

impl ToolGateSkillReceipt {
    pub fn state(&self) -> &Arc<StateRuntime> {
        &self.state
    }

    pub fn thread(&self) -> ThreadId {
        self.anchor.thread
    }

    pub async fn skills(&self) -> Result<BTreeSet<String>> {
        let latest = self.state.tool_gate_skills(self.thread()).await?;
        let mut receipts = receipts();
        let held = receipts
            .get_mut(&self.anchor)
            .context("live tool gate receipt is not registered")?;
        held.skills.extend(latest);
        Ok(held.skills.clone())
    }
}

impl Drop for ToolGateSkillReceipt {
    fn drop(&mut self) {
        let mut receipts = receipts();
        if let Some(held) = receipts.get_mut(&self.anchor) {
            held.receipts -= 1;
            if held.receipts == 0 {
                receipts.remove(&self.anchor);
            }
        }
    }
}

impl StateRuntime {
    pub async fn observe_tool_gate_skills(
        self: &Arc<Self>,
        thread: ThreadId,
    ) -> Result<ToolGateSkillReceipt> {
        // Publish the receipt before releasing SQLite's writer reservation, so a
        // concurrent deletion either preserves its last grants or precedes it.
        let mut tx = self.pool.begin_immediate().await?;
        let skills = read_tool_gate_skills(&mut *tx, thread).await?;
        let anchor = Anchor {
            database: self.sqlite().state_db_path(),
            thread,
        };
        {
            let mut receipts = receipts();
            let held = receipts.entry(anchor.clone()).or_default();
            held.receipts += 1;
            held.skills.extend(skills);
        }
        let receipt = ToolGateSkillReceipt {
            anchor,
            state: Arc::clone(self),
        };
        tx.commit().await?;
        Ok(receipt)
    }

    pub(in crate::runtime) async fn preserve_tool_gate_receipts_before_deletion(
        &self,
        tx: &mut SqliteTransaction<'_>,
        threads: &[ThreadId],
    ) -> Result<()> {
        let database = self.sqlite().state_db_path();
        for &thread in threads {
            let anchor = Anchor {
                database: database.clone(),
                thread,
            };
            if !receipts().contains_key(&anchor) {
                continue;
            }
            let skills = read_tool_gate_skills(&mut **tx, thread).await?;
            if let Some(held) = receipts().get_mut(&anchor) {
                held.skills.extend(skills);
            }
        }
        Ok(())
    }
}

fn receipts() -> MutexGuard<'static, HashMap<Anchor, HeldGrants>> {
    LIVE_RECEIPTS.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
pub(super) fn has_receipt(state: &StateRuntime, thread: ThreadId) -> bool {
    receipts().contains_key(&Anchor {
        database: state.sqlite().state_db_path(),
        thread,
    })
}
