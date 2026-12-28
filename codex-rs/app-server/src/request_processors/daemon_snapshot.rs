//! Selects persistent root threads for managed daemon recovery using normal resume semantics.
//! Only threads successfully persisted through the existing thread store become candidates.

use super::ThreadRequestProcessor;
use codex_app_server_transport::daemon_recovery::RecoveryReason;
use codex_app_server_transport::daemon_recovery::RecoverySnapshot;
use codex_app_server_transport::daemon_recovery::RecoveryTurn;
use codex_thread_store::PersistContext;
use tracing::warn;

impl ThreadRequestProcessor {
    pub(crate) async fn restore_openrouter_candidates(&self, snapshot: &mut RecoverySnapshot) {
        match codex_core::recover_openrouter_batches(&self.config).await {
            Ok(jobs) => {
                for (thread, turn, owner) in jobs {
                    let id = thread.to_string();
                    snapshot.loaded.insert(owner.root.to_string());
                    snapshot.loaded.insert(id.clone());
                    if thread != owner.root {
                        snapshot.paid_children.insert(id.clone());
                    }
                    snapshot.turns.entry(id).or_insert_with(|| RecoveryTurn {
                        reason: RecoveryReason::Interrupted,
                        turn_id: turn,
                        client_turn_id: None,
                        prompt_cache_ttl: owner.prompt_cache_ttl,
                        output_schema: None,
                        service_tier: None,
                        cyber_access_program: owner.cyber_access_program,
                        local_environment: Some(codex_app_server_protocol::ThreadEnvironment {
                            environment_id: codex_exec_server::LOCAL_ENVIRONMENT_ID.into(),
                            cwd: owner.cwd.into(),
                            runtime_workspace_roots: owner
                                .workspace_roots
                                .into_iter()
                                .map(Into::into)
                                .collect(),
                        }),
                    });
                }
            }
            Err(error) => tracing::warn!(%error,"could not discover pending OpenRouter jobs"),
        }
    }

    #[expect(
        clippy::await_holding_invalid_type,
        reason = "snapshot selection must be serialized against pending unloads"
    )]
    pub(crate) async fn daemon_recovery_snapshot(&self) -> RecoverySnapshot {
        let mut snapshot = RecoverySnapshot::default();
        for thread_id in self.thread_manager.list_thread_ids().await {
            let pending_unloads = self.pending_thread_unloads.lock().await;
            if pending_unloads.contains_key(&thread_id) {
                continue;
            }
            let Ok(thread) = self.thread_manager.get_thread(thread_id).await else {
                continue;
            };
            let config = thread.config_snapshot().await;
            let child = config.parent_thread_id.is_some();
            if config.ephemeral || !child && config.session_source.is_non_root_agent() {
                continue;
            }
            let interrupted_turn = async || {
                let interrupted = thread.interrupted_turn().await?;
                if child
                    && !thread
                        .has_paid_openrouter_step(&interrupted.0)
                        .await
                        .unwrap_or(false)
                {
                    return None;
                }
                Some(interrupted)
            };
            if (child || !thread.needs_runtime_recovery()) && interrupted_turn().await.is_none() {
                continue;
            }
            if let Err(err) = self
                .thread_store
                .persist_thread(thread_id, PersistContext::Standard)
                .await
            {
                warn!(%thread_id, %err, "skipping daemon restore for thread that could not be persisted");
                continue;
            }
            // Recheck the queue receipt and paid ownership after the storage barrier.
            let interrupted = interrupted_turn().await;
            if interrupted.is_none() && (child || !thread.needs_runtime_recovery()) {
                continue;
            }
            if child {
                snapshot.paid_children.insert(thread_id.to_string());
            }
            snapshot.loaded.insert(thread_id.to_string());
            let continuation = interrupted
                .map(|turn| (RecoveryReason::Interrupted, turn))
                .or_else(|| {
                    thread
                        .rollover_pause()
                        .map(|turn| (RecoveryReason::RolloverPause, turn))
                });
            if let Some((reason, (turn_id, options, environment))) = continuation {
                snapshot.turns.insert(
                    thread_id.to_string(),
                    RecoveryTurn {
                        reason,
                        prompt_cache_ttl: options.prompt_cache_ttl,
                        turn_id,
                        client_turn_id: options.client_turn_id,
                        output_schema: options.final_output_json_schema,
                        service_tier: options.service_tier,
                        cyber_access_program: options.cyber_access_program,
                        local_environment: Some((&environment).into()),
                    },
                );
            }
        }
        snapshot
    }

    pub(crate) async fn park_openrouter_steps(&self, snapshot: &RecoverySnapshot) {
        for (id, saved) in &snapshot.turns {
            if saved.reason != RecoveryReason::Interrupted {
                continue;
            }
            let Ok(thread_id) = codex_protocol::ThreadId::from_string(id) else {
                continue;
            };
            let Ok(thread) = self.thread_manager.get_thread(thread_id).await else {
                continue;
            };
            match thread.park_openrouter_step(&saved.turn_id).await {
                Ok(true) => self.thread_watch_manager.note_thread_shutdown(id).await,
                Ok(false) => {}
                Err(error) => tracing::warn!(%thread_id,%error,"failed to park paid step"),
            }
        }
    }
}
