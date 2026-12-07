use codex_protocol::ThreadId;
use codex_protocol::error::CodexErr;
use codex_protocol::error::Result as CodexResult;
use codex_thread_store::LocalThreadStore;
use codex_thread_store::PersistContext;

use super::ForkHistory;
use super::ForkPersistence;
use super::ForkSnapshot;
use super::InitialHistory;
use super::NewThread;
use super::StartThreadOptions;
use super::ThreadManager;
use super::ThreadManagerState;
use super::ThreadSpawnRequest;
use crate::session::tool_gate_state::ToolGateParent;

impl ThreadManager {
    /// Only a source selected by the store is authoritative; imported history is not.
    pub async fn fork_thread_from_store_history(
        &self,
        snapshot: ForkSnapshot,
        options: StartThreadOptions,
        history: InitialHistory,
        verified_source: Option<ThreadId>,
    ) -> CodexResult<NewThread> {
        if let Some(source) = verified_source
            && !matches!(&history, InitialHistory::Resumed(resumed) if resumed.conversation_id == source)
        {
            return Err(CodexErr::InvalidRequest(
                "fork source does not match store history".to_owned(),
            ));
        }
        Box::pin(self.fork_thread_with_initial_history(
            options,
            ForkHistory {
                snapshot,
                initial_history: history,
                persistence: ForkPersistence::Copied,
                tool_gate_source: verified_source,
            },
        ))
        .await
    }

    pub(super) async fn verified_legacy_tool_gate_source(
        &self,
        history: &InitialHistory,
    ) -> CodexResult<Option<ThreadId>> {
        let InitialHistory::Resumed(source) = history else {
            return Ok(None);
        };
        let Some(path) = &source.rollout_path else {
            return Ok(None);
        };
        let Some(local) = self
            .state
            .thread_store
            .as_any()
            .downcast_ref::<LocalThreadStore>()
        else {
            return Ok(None);
        };
        let Some(state) = local.state_db().await else {
            return Ok(None);
        };
        let source_id = source.conversation_id;
        let row = state.get_thread(source_id).await.map_err(|error| {
            CodexErr::Fatal(format!("could not verify fork source {source_id}: {error}"))
        })?;
        Ok(row
            .filter(|row| {
                codex_rollout::plain_rollout_path(&row.rollout_path)
                    == codex_rollout::plain_rollout_path(path)
            })
            .map(|row| row.id))
    }
}

impl ThreadSpawnRequest {
    pub(super) async fn bind_tool_gate_parent(
        &mut self,
        manager: &ThreadManagerState,
    ) -> CodexResult<()> {
        let Some(source) = self.tool_gate_source else {
            return Ok(());
        };
        let parent = manager.get_thread(source).await.ok();
        if let Some(parent) = parent
            .as_ref()
            .and_then(|parent| parent.session.ephemeral_tool_gates())
        {
            self.options
                .thread_extension_init
                .insert(ToolGateParent::Ephemeral(parent));
        } else if let Some(local) = manager
            .thread_store
            .as_any()
            .downcast_ref::<LocalThreadStore>()
            && let Some(state) = local.state_db().await
        {
            if !self.options.config.tool_gates.is_empty()
                && let Some(parent) = parent
                && state
                    .get_thread(source)
                    .await
                    .map_err(|error| {
                        CodexErr::Fatal(format!(
                            "could not verify tool gate parent {source}: {error}"
                        ))
                    })?
                    .is_none()
            {
                parent
                    .session
                    .try_ensure_rollout_materialized(PersistContext::Standard)
                    .await?;
            }
            self.options
                .thread_extension_init
                .insert(ToolGateParent::Durable {
                    thread: source,
                    state,
                });
        }
        Ok(())
    }
}
