//! An invitation belongs to an exact turn. Only a terminal acknowledgment
//! transfers custody to the thread until the managed restart.

use super::Session;
use super::turn_context::TurnContext;
use crate::CodexThread;
use crate::TurnStartOptions;
use crate::context::ContextualUserFragment;
use crate::context::InternalContextSource;
use crate::context::InternalModelContextFragment;
use crate::runtime_holds::RuntimeHold;
use crate::state::TaskKind;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::ThreadSource;
use codex_protocol::protocol::TurnEnvironmentSelection;

const ACK: &str = "Paused for server rollover.";

enum Invitation {
    Queued,
    Delivered,
    Acknowledged,
}

impl TurnContext {
    // TurnComplete also carries progress text when no final answer exists.
    // Accept only the model's final answer, before losing that distinction.
    pub(super) fn acknowledge_rollover(&self, answer: Option<&str>) {
        if answer
            .and_then(|text| text.trim_end().lines().next_back())
            .is_some_and(|line| line.trim() == ACK)
        {
            self.extension_data
                .insert_if(Invitation::Acknowledged, |state| {
                    matches!(state, Some(Invitation::Delivered))
                });
        }
    }
}

/// Keep this checkpoint resident through the ordinary idle timeout, just
/// like any other outstanding work. A subsequent start cancels the restart.
pub(super) struct Pause {
    _hold: RuntimeHold,
    checkpoint: (String, TurnStartOptions, TurnEnvironmentSelection),
}

impl CodexThread {
    /// Never start a turn to deliver a call or redirect it to a successor.
    pub async fn invite_rollover(&self, expected_turn: &str) -> bool {
        // Same chat sources as read receipts. Don't resolve the model
        // catalogue or clone the environment just to classify a thread.
        match self
            .session
            .state
            .lock()
            .await
            .session_configuration
            .thread_source
            .as_ref()
        {
            None | Some(ThreadSource::User) => {}
            Some(ThreadSource::Feature(name)) if name == "agent_created_thread" => {}
            _ => return false,
        }
        let active = self.session.active_turn.lock().await;
        let Some(turn) = active.as_ref().filter(|turn| turn.finishing.is_none()) else {
            return false;
        };
        let Some(task) = turn.task.as_ref() else {
            return false;
        };
        let context = &task.turn_context;
        if task.kind != TaskKind::Regular
            || context.sub_id != expected_turn
            || context.config.ephemeral
            || context.parent_thread_id.is_some()
            || context.session_source.is_non_root_agent()
            || task.cancellation_token.is_cancelled()
            || context.final_output_json_schema.is_some()
            || self.session.recovery_point(context).is_none()
        {
            return false;
        }
        context
            .extension_data
            .insert_if(Invitation::Queued, |previous| previous.is_none())
    }

    pub fn rollover_pause(&self) -> Option<(String, TurnStartOptions, TurnEnvironmentSelection)> {
        self.thread_extension_data()
            .get::<Pause>()
            .map(|pause| pause.checkpoint.clone())
    }
}

impl Session {
    pub(super) async fn deliver_rollover_call(&self, turn: &TurnContext) {
        match turn.extension_data.get::<Invitation>().as_deref() {
            Some(Invitation::Queued) => {
                turn.extension_data.insert(Invitation::Delivered);
            }
            Some(Invitation::Acknowledged) => {
                // A late steer or hook continued this turn past the answer.
                turn.extension_data.insert(Invitation::Delivered);
                return;
            }
            Some(Invitation::Delivered) | None => return,
        }
        let item = ContextualUserFragment::into(InternalModelContextFragment::new(
            InternalContextSource::from_static("rollover_call"),
            format!(
                "The user requested a server rollover. Wind down this turn at a safe stopping point. If finished or waiting for the user, finish normally. Otherwise leave a brief checkpoint with the next step. To resume automatically after restart, end this turn's final answer with this exact line:\n{ACK}"
            ),
        ));
        self.record_conversation_items(turn, turn.model_info(), std::slice::from_ref(&item))
            .await;
    }

    pub(crate) fn park_rollover(&self, turn: &TurnContext, terminal: &EventMsg) {
        let EventMsg::TurnComplete(done) = terminal else {
            return;
        };
        if done.error.is_some()
            || done.turn_id != turn.sub_id
            || done.last_agent_message.is_none()
            || !matches!(
                turn.extension_data.get::<Invitation>().as_deref(),
                Some(Invitation::Acknowledged)
            )
        {
            return;
        }
        if let Some(checkpoint) = self.recovery_point(turn)
            && let Some(hold) = self.runtime_holds.acquire()
        {
            self.services.thread_extension_data.insert(Pause {
                _hold: hold,
                checkpoint,
            });
        }
    }
}
