//! Inspect wake attribution without transferring queue custody before task admission.

use super::InputQueue;
use super::PendingMailboxCommunication;
use super::TurnStartOptions;

pub(super) fn start_options<'a>(
    mut pending: impl DoubleEndedIterator<Item = &'a PendingMailboxCommunication> + Clone,
) -> TurnStartOptions {
    // A later follow-up supersedes the earlier choice, including an omitted choice.
    let mut options = pending
        .clone()
        .rev()
        .find(|mail| mail.communication.trigger_turn)
        .map_or_default(|mail| mail.start_options.clone());
    options.parent_turn_id = pending
        .clone()
        .filter(|mail| mail.communication.trigger_turn)
        .map(|mail| mail.start_options.parent_turn_id.as_deref())
        .reduce(|expected, candidate| expected.filter(|id| candidate == Some(*id)))
        .and_then(|id| id.filter(|id| !id.trim().is_empty()).map(str::to_string));
    options.root_turn_id = pending
        .find(|mail| mail.communication.trigger_turn)
        .and_then(|mail| {
            mail.start_options
                .parent_turn_id
                .as_deref()
                .filter(|id| !id.trim().is_empty())
                .and(mail.start_options.root_turn_id.as_deref())
                .filter(|id| !id.trim().is_empty())
        })
        .map(str::to_string);
    options
}

impl InputQueue {
    /// Observe wake metadata without consuming controller mail. Only the
    /// recipient's admitted delivery may drain that mailbox.
    pub(crate) async fn pending_wake_options(&self) -> Option<TurnStartOptions> {
        let pending = self.mailbox_pending_mails.lock().await;
        let trigger = pending.ready.iter().find(|mail| mail.communication.trigger_turn)?;
        let mut options = start_options(pending.ready.iter());
        options.initiating_agent_path = Some(trigger.communication.author.clone());
        Some(options)
    }

    #[cfg(test)]
    pub(crate) async fn pending_mailbox_snapshot(
        &self,
    ) -> (Vec<crate::PendingAgentMessage>, TurnStartOptions) {
        let mut pending = self.mailbox_pending_mails.lock().await;
        self.read_mailbox(&mut pending.ready);
        (
            pending
                .ready
                .iter()
                .map(|mail| mail.communication.clone())
                .collect(),
            start_options(pending.ready.iter()),
        )
    }
}
