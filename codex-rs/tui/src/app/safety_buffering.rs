//! Safety-buffered turn retries that preserve the source thread.

use super::*;
use crate::app_server_session::turn_permissions_overrides;
use crate::chatwidget::UserMessage;

pub(super) struct SafetyBufferedRetry {
    pub(super) thread_id: ThreadId,
    pub(super) turn_id: String,
    pub(super) model: String,
    pub(super) turn: AppCommand,
    pub(super) prompt: UserMessage,
}

impl App {
    pub(super) async fn retry_safety_buffered_turn(
        &mut self,
        _tui: &mut tui::Tui,
        app_server: &mut AppServerSession,
        retry: SafetyBufferedRetry,
    ) {
        let SafetyBufferedRetry {
            thread_id,
            turn_id,
            model,
            mut turn,
            prompt,
        } = retry;
        if self.active_thread_id != Some(thread_id)
            || self.chat_widget.thread_id() != Some(thread_id)
            || self.primary_thread_id != Some(thread_id)
        {
            return;
        }
        if !self.chat_widget.can_retry_safety_buffered_turn(&turn_id) {
            return;
        }

        let retry_config = self.chat_widget.config_ref().clone();
        if self.pending_server_profiles.contains_key(&thread_id) {
            self.reject_safety_retry_preflight(
                prompt,
                color_eyre::eyre::eyre!("Wait for permissions to update before forking."),
            );
            return;
        }

        let AppCommand::UserTurn {
            cwd,
            active_permission_profile,
            model: turn_model,
            effort,
            collaboration_mode,
            ..
        } = &mut turn
        else {
            self.chat_widget.add_error_message(
                "Failed to retry with a faster model: original turn is unavailable.".to_string(),
            );
            return;
        };
        let permissions_override = Self::turn_permissions_override_from_config(
            &retry_config,
            active_permission_profile.as_ref(),
            self.runtime_permission_profile_override
                .as_ref()
                .and_then(RuntimePermissionProfileOverride::turn_permission_profile),
        );
        if let Err(err) = turn_permissions_overrides(permissions_override, cwd.as_path()) {
            self.chat_widget
                .add_error_message(format!("Failed to retry with a faster model: {err}"));
            return;
        }
        if let Err(message) = self.daybreak_program_for_turn(thread_id, &model) {
            self.reject_safety_retry_preflight(prompt, message);
            return;
        }
        *turn_model = model.clone();
        *effort = Some(ReasoningEffortConfig::Low);
        *collaboration_mode = collaboration_mode.as_ref().map(|mode| {
            mode.with_updates(
                Some(model),
                Some(Some(ReasoningEffortConfig::Low)),
                /*developer_instructions*/ None,
            )
        });

        self.enqueue_safety_fork(app_server, thread_id, turn_id, turn, prompt)
            .await;
    }

    #[cfg(test)]
    pub(super) async fn retry_safety_buffered_turn_and_settle(
        &mut self,
        tui: &mut tui::Tui,
        server: &mut AppServerSession,
        retry: SafetyBufferedRetry,
    ) {
        self.retry_safety_buffered_turn(tui, server, retry).await;
        self.settle_navigation(tui, server)
            .await
            .expect("safety fork settles");
    }

    fn reject_safety_retry_preflight(&mut self, prompt: UserMessage, err: impl std::fmt::Display) {
        // No retry was admitted; the source turn still owns its live input and retry state.
        self.chat_widget.restore_user_message_to_composer(prompt);
        self.chat_widget
            .add_error_message(format!("Failed to retry with a faster model: {err}"));
    }
}

pub(super) fn safety_retry_fork_point(turns: &[Turn], turn_id: &str) -> Result<()> {
    let Some(turn_index) = turns.iter().position(|turn| turn.id == turn_id) else {
        return Err(color_eyre::eyre::eyre!(
            "interrupted turn {turn_id} is missing from the source thread"
        ));
    };
    if turn_index + 1 != turns.len() {
        return Err(color_eyre::eyre::eyre!(
            "interrupted turn {turn_id} is no longer the latest turn"
        ));
    }
    if turns[turn_index].status == TurnStatus::InProgress {
        return Err(color_eyre::eyre::eyre!(
            "interrupted turn {turn_id} is still in progress"
        ));
    }

    let Some(previous_turn) = turns[..turn_index].last() else {
        return Ok(());
    };
    if previous_turn.status == TurnStatus::InProgress {
        return Err(color_eyre::eyre::eyre!(
            "previous turn {} is still in progress",
            previous_turn.id
        ));
    }

    Ok(())
}

#[cfg(test)]
#[path = "safety_buffering_tests.rs"]
mod tests;
