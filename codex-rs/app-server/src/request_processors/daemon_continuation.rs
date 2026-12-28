//! Attempts one new continuation turn immediately after daemon thread restoration.
//! Only an acknowledged rollover pause can continue a completed turn.
//! Superseded work is discarded; recovery never waits for a later idle event.
//! Permissions and the saved local executor selection must match the resumed runtime.

use super::ThreadRequestProcessor;
use codex_app_server_protocol::ThreadEnvironment;
use codex_app_server_transport::daemon_recovery::RecoveryReason;
use codex_app_server_transport::daemon_recovery::RecoveryTurn;
use codex_core::TurnInput;
use codex_core::TurnInputRequest;
use codex_core::TurnInputSubmission;
use codex_core::TurnStartOptions;
use codex_core::context::ContextualUserFragment;
use codex_core::context::InternalContextSource;
use codex_core::context::InternalModelContextFragment;
use codex_protocol::ThreadId;
use codex_protocol::protocol::EnvironmentConfigState;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::TurnAbortReason;
use codex_protocol::protocol::TurnAbortedEvent;
use codex_rollout::RolloutItem;

impl ThreadRequestProcessor {
    pub(crate) async fn continue_daemon_turn(&self, thread_id: &str, saved: RecoveryTurn) {
        let Ok(thread_id) = ThreadId::from_string(thread_id) else {
            return;
        };
        let Ok(thread) = self.thread_manager.get_thread(thread_id).await else {
            return;
        };
        let Some(path) = thread.rollout_path() else {
            return;
        };
        let history = match codex_rollout::RolloutRecorder::load_rollout_items(&path).await {
            Ok((history, _, _)) => history,
            Err(err) => {
                tracing::warn!(%thread_id, %err, "failed to read daemon recovery history");
                return;
            }
        };
        // The snapshot has complete recorded input, but the old process may have
        // completed or replaced its turn during the shutdown grace period.
        let Some(start) = history.iter().rposition(|item| {
            matches!(
                item,
                RolloutItem::EventMsg {
                    event: EventMsg::TurnStarted(_),
                    ..
                }
            )
        }) else {
            return;
        };
        if !matches!(&history[start], RolloutItem::EventMsg { event: EventMsg::TurnStarted(event), .. }
            if event.turn_id == saved.turn_id)
        {
            return;
        }
        let mut completed = false;
        for item in &history[start..] {
            match item.event_msg() {
                Some(EventMsg::TurnComplete(done)) if done.turn_id == saved.turn_id => {
                    if saved.reason == RecoveryReason::Interrupted || done.error.is_some() {
                        return;
                    }
                    completed = true;
                }
                Some(EventMsg::TurnAborted(event))
                    if event.turn_id.as_ref().is_none_or(|id| id == &saved.turn_id) =>
                {
                    return;
                }
                _ => {}
            }
        }
        if saved.reason == RecoveryReason::RolloverPause && !completed {
            return;
        }
        let previous_context = history.iter().rev().find_map(|item| match item {
            RolloutItem::TurnContext(context)
                if context.turn_id.as_ref() == Some(&saved.turn_id) =>
            {
                Some(context)
            }
            _ => None,
        });
        let config = thread.config_snapshot().await;
        let [environment] = config.environment_selections() else {
            return;
        };
        if environment.environment_id != codex_exec_server::LOCAL_ENVIRONMENT_ID
            || environment.config != EnvironmentConfigState::FromThread
            || saved.local_environment.as_ref() != Some(&ThreadEnvironment::from(environment))
        {
            return;
        }
        // Recovery must not override a stricter saved or newly configured policy.
        if previous_context
            .is_some_and(|context| context.permission_profile != config.permission_profile)
        {
            return;
        }
        match thread.has_paid_openrouter_step(&saved.turn_id).await {
            Ok(true) if saved.reason == RecoveryReason::RolloverPause => return,
            Ok(true) => {
                if let Err(error) = thread
                    .recover_openrouter_step(codex_protocol::turn_input::RecoverTurnRequest {
                        turn_id: saved.turn_id,
                        thread_settings: Default::default(),
                        trace: None,
                        prompt_cache_ttl: saved.prompt_cache_ttl,
                        cyber_access_program: saved.cyber_access_program,
                    })
                    .await
                {
                    tracing::warn!(%thread_id,%error,"failed to recover paid step");
                }
                return;
            }
            Err(error) => {
                tracing::warn!(%thread_id,%error,"cannot establish ownership of interrupted paid step");
                return;
            }
            Ok(false) => {}
        }
        let Some(previous_context) = previous_context else {
            return;
        };
        let (trigger, message) = match saved.reason {
            RecoveryReason::Interrupted => (
                "daemon_recovery",
                "The server restarted and interrupted the previous turn. Continue the unfinished work from the saved conversation. Check the current state before repeating actions that may already have completed.",
            ),
            RecoveryReason::RolloverPause => (
                "rollover_resume",
                "The server rollover is complete. Please restart now. Continue from your checkpoint; check the current state before repeating any actions.",
            ),
        };
        let continuation = ContextualUserFragment::into(InternalModelContextFragment::new(
            InternalContextSource::from_static(trigger),
            message,
        ));
        let request = TurnInputRequest::new(TurnInput::ResponseItem(continuation)).on_start(
            TurnStartOptions {
                turn_trigger: Some(trigger.to_string()),
                prompt_cache_ttl: saved.prompt_cache_ttl,
                final_output_json_schema: saved.output_schema,
                service_tier: saved.service_tier,
                cyber_access_program: saved.cyber_access_program,
                root_turn_id: previous_context.root_turn_id.clone(),
                ..Default::default()
            },
        );
        // A cooperative pause already has a successful terminal record.
        if saved.reason == RecoveryReason::Interrupted
            && let Err(err) = thread
                .append_rollout_items(&[RolloutItem::EventMsg(EventMsg::TurnAborted(
                    TurnAbortedEvent {
                        root_turn_id: None,
                        turn_id: Some(saved.turn_id.clone()),
                        client_turn_id: saved.client_turn_id,
                        reason: TurnAbortReason::Interrupted,
                        error: None,
                        started_at: None,
                        completed_at: None,
                        duration_ms: None,
                    },
                ))])
                .await
        {
            tracing::warn!(%thread_id, %err, "failed to close interrupted turn history");
            return;
        }
        match thread.continue_turn_if_idle(request, saved.turn_id).await {
            Ok(TurnInputSubmission::Started { .. }) => {
                crate::extensions::send_thread_warning(
                    &self.outgoing,
                    &self.thread_state_manager,
                    thread_id,
                    match saved.reason {
                        RecoveryReason::Interrupted => "Resuming interrupted work",
                        RecoveryReason::RolloverPause => "Resuming after server rollover",
                    }
                    .to_string(),
                )
                .await;
            }
            Ok(TurnInputSubmission::NotSubmitted { reason }) => {
                tracing::debug!(%thread_id, ?reason, "recovery continuation was not started");
            }
            Ok(TurnInputSubmission::Steered { .. } | TurnInputSubmission::Accepted) => {
                // continue_turn_if_idle uses start_if_idle, which cannot steer or
                // enter the agent-message path that returns Accepted.
                unreachable!("continuation must start or decline")
            }
            Err(err) => tracing::warn!(%thread_id, %err, "recovery continuation failed"),
        }
    }
}
