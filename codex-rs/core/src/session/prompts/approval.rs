//! Approval operations in the app server are replies to registrations. Direct
//! core callers may instead identify an unbound command or patch by label.
use super::Answer;
use super::Prompts;
use super::ReplyTo;
use super::Session;
use crate::CodexThread;
use crate::elicitation::PauseGuard;
use crate::state::PendingApproval;
use codex_protocol::protocol::ApplyPatchApprovalRequestEvent;
use codex_protocol::protocol::Event;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::ExecApprovalRequestEvent;
use codex_protocol::protocol::ReviewDecision;
use codex_protocol::protocol::TurnAbortReason;
use std::sync::Arc;
use tokio::sync::oneshot;
use uuid::Uuid;

pub(in crate::session) struct Command {
    pub(in crate::session) label: String,
    pub(in crate::session) approval: PendingApproval,
    pub(in crate::session) _pause: Option<PauseGuard>,
}

pub(in crate::session) struct Patch {
    pub(in crate::session) label: String,
    pub(in crate::session) turn_id: String,
    pub(in crate::session) sender: oneshot::Sender<ReviewDecision>,
}

#[derive(Clone, Copy)]
pub(in crate::session) enum Target<'a> {
    Bound(Uuid),
    Direct(&'a str, Option<&'a str>),
}

impl Prompts {
    pub(in crate::session) fn take_command(&self, target: Target<'_>) -> Option<PendingApproval> {
        let command = match target {
            Target::Bound(id) => self.commands.take(id),
            Target::Direct(label, turn) => self.commands.take_direct(|c| {
                c.label == label && turn.is_none_or(|id| c.approval.turn_id == id)
            }),
        }?;
        (!command.approval.sender.is_closed()).then_some(command.approval)
    }

    fn take_patch(&self, target: Target<'_>) -> Option<Patch> {
        match target {
            Target::Bound(id) => self.patches.take(id),
            Target::Direct(label, turn) => self
                .patches
                .take_direct(|p| p.label == label && turn.is_none_or(|id| p.turn_id == id)),
        }
    }
}

impl CodexThread {
    /// Bind one command attempt. Send None if the client failed to answer.
    pub async fn command_reply(
        self: &Arc<Self>,
        request: &ExecApprovalRequestEvent,
    ) -> Option<ReplyTo<Option<ReviewDecision>>> {
        let id = request.reply_id?;
        let active = self.session.active_turn.lock().await;
        let closed = active.as_ref()?.prompts.commands.bind(id)?;
        let label = request.effective_approval_id();
        let turn_id = request.turn_id.clone();
        Some(ReplyTo::new(self, id, closed, move |decision| {
            Answer::Command {
                label,
                turn_id,
                decision,
            }
        }))
    }

    pub async fn patch_reply(
        self: &Arc<Self>,
        request: &ApplyPatchApprovalRequestEvent,
    ) -> Option<ReplyTo<ReviewDecision>> {
        let id = request.reply_id?;
        let active = self.session.active_turn.lock().await;
        let closed = active.as_ref()?.prompts.patches.bind(id)?;
        let label = request.call_id.clone();
        Some(ReplyTo::new(self, id, closed, move |decision| {
            Answer::Patch { label, decision }
        }))
    }
}

impl Session {
    pub(in crate::session) async fn resolve_patch_approval(
        self: &Arc<Self>,
        target: Target<'_>,
        decision: ReviewDecision,
    ) {
        let Some(patch) = self
            .active_turn
            .lock()
            .await
            .as_ref()
            .and_then(|turn| turn.prompts.take_patch(target))
        else {
            return;
        };
        if decision == ReviewDecision::Abort {
            Box::pin(self.abort_turn_if_active(&patch.turn_id, TurnAbortReason::Interrupted, None))
                .await;
        }
        let _ = patch.sender.send(decision);
    }
}

/// Retire network approvals in event order, including when the proxy drops
/// the wait before a new request for the same host is published.
pub(in crate::session) struct NetworkPrompt<'a> {
    pub(in crate::session) events: &'a async_channel::Sender<Event>,
    pub(in crate::session) turn_id: &'a str,
    pub(in crate::session) reply_id: Uuid,
}

impl Drop for NetworkPrompt<'_> {
    fn drop(&mut self) {
        let _ = self.events.try_send(Event {
            id: self.turn_id.to_owned(),
            msg: EventMsg::NetworkApprovalResolved {
                reply_id: self.reply_id,
            },
        });
    }
}
