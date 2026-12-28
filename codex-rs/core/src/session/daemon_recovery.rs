//! Captures interrupted turns for daemon recovery and restores persisted turn attribution.
//! Publish the final turn selection only after the caller has persisted the thread.

use super::Session;
use crate::state::RunningTask;
use crate::state::TaskKind;
use codex_protocol::protocol::EnvironmentConfigState;
use codex_protocol::protocol::TurnEnvironmentSelection;
use std::sync::Arc;

/// The initial input and turn-start injections have entered the rollout writer.
pub(super) struct RecordedTurnInput;

impl RunningTask {
    /// A flush can capture this turn's startup input even while later mail is in flight.
    pub(super) fn is_recovery_candidate(&self) -> bool {
        self.kind == TaskKind::Regular
            && !self.cancellation_token.is_cancelled()
            && self
                .turn_context
                .extension_data
                .get::<RecordedTurnInput>()
                .is_some()
    }
}

impl Session {
    pub(crate) async fn recovered_turn_start_options(
        &self,
        turn_id: &str,
    ) -> crate::TurnStartOptions {
        self.state
            .lock()
            .await
            .recovered_turn_start_options(turn_id)
    }

    /// Only recorded input or a journaled standalone compaction may be continued.
    pub(crate) async fn interrupted_turn(
        &self,
    ) -> Option<(String, crate::TurnStartOptions, TurnEnvironmentSelection)> {
        let mut active = self.active_turn.lock().await;
        let task = active.as_ref()?.task.as_ref()?;
        if task.cancellation_token.is_cancelled() {
            return None;
        }
        let context = Arc::clone(&task.turn_context);
        match task.kind {
            crate::state::TaskKind::Regular => {
                if context.extension_data.get::<RecordedTurnInput>().is_none() {
                    drop(active);
                    if !self.recoverable_queued_turn(&context).await {
                        return None;
                    }
                    active = self.active_turn.lock().await;
                    let task = active.as_ref()?.task.as_ref()?;
                    if !Arc::ptr_eq(&task.turn_context, &context)
                        || task.cancellation_token.is_cancelled()
                    {
                        return None;
                    }
                }
            }
            crate::state::TaskKind::Compact
                if crate::client::openrouter_batch::has_standalone_compaction(
                    &context.config.codex_home,
                    self.thread_id(),
                    &context.sub_id,
                )
                .ok()? => {}
            _ => return None,
        }
        self.recovery_point(&context)
    }

    pub(super) fn recovery_point(
        &self,
        context: &super::turn_context::TurnContext,
    ) -> Option<(String, crate::TurnStartOptions, TurnEnvironmentSelection)> {
        let settings = context.next_step_settings.load();
        let environments = self.services.turn_environments.snapshot_now();
        // Remote identities/configuration are not persisted across daemon restarts.
        // TODO(anp): Persist and restore the full selection when recovering interrupted turns.
        if environments.environments.len() != 1 {
            return None;
        }
        let environment = environments.single_local_environment()?.selection();
        if environment.config != EnvironmentConfigState::FromThread {
            return None;
        }
        Some((
            context.sub_id.clone(),
            crate::TurnStartOptions {
                client_turn_id: context.client_turn_id.clone(),
                final_output_json_schema: context.final_output_json_schema.clone(),
                service_tier: Some(settings.service_tier.clone().unwrap_or_else(|| {
                    codex_protocol::config_types::SERVICE_TIER_DEFAULT_REQUEST_VALUE.to_string()
                })),
                prompt_cache_ttl: context.prompt_cache_ttl,
                cyber_access_program: context.cyber_access_program,
                ..Default::default()
            },
            environment,
        ))
    }
}
