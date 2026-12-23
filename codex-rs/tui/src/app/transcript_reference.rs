use chrono::DateTime;
use chrono::SecondsFormat;
use codex_app_server_protocol::ServerNotification;
use codex_app_server_protocol::ThreadItem;
use codex_app_server_protocol::ThreadItemPayload;
use codex_protocol::ThreadId;

use super::App;
use super::AppServerSession;
use super::ThreadBufferedEvent;
use super::ThreadEventStore;
use crate::AppServerTarget;
use crate::clipboard_copy::CopyFormat;
use crate::history_cell::AgentMarkdownCell;
use crate::history_cell::HistoryCell;
use crate::history_cell::UserHistoryCell;
use crate::prompt_order::PromptAnchor;
use crate::ssh_backends::ssh_alias;
use crate::tui::Tui;

const NO_SAVED_ITEM: &str = "No saved reference for this item";

#[derive(Clone, Copy)]
enum ItemSource<'a> {
    User(&'a PromptAnchor),
    Agent(&'a str),
}

impl<'a> ItemSource<'a> {
    fn of(cell: &'a dyn HistoryCell) -> Option<Self> {
        let cell = cell.as_any();
        if let Some(user) = cell.downcast_ref::<UserHistoryCell>() {
            return user.prompt_anchor().map(Self::User);
        }
        if let Some(reply) = cell.downcast_ref::<AgentMarkdownCell>() {
            return reply.item_id.as_deref().map(Self::Agent);
        }
        None
    }

    fn matches(&self, turn: &str, item: &ThreadItem) -> bool {
        if item.id().is_empty() || turn.is_empty() {
            return false;
        }
        match (self, &item.payload) {
            (Self::User(anchor), ThreadItemPayload::UserMessage { id, .. }) => {
                anchor.turn_id == turn && anchor.item_id == *id
            }
            (Self::Agent(expected), ThreadItemPayload::AgentMessage { id, .. }) => *expected == id,
            _ => false,
        }
    }
}

struct SavedItem<'a> {
    turn: &'a str,
    item: &'a str,
    started_at_ms: Option<i64>,
    completed_at_ms: Option<i64>,
}

impl<'a> SavedItem<'a> {
    fn resolve(store: &'a ThreadEventStore, source: ItemSource<'_>) -> Option<Self> {
        let events = store
            .buffer
            .iter()
            .rev()
            .filter_map(|buffered| match buffered {
                ThreadBufferedEvent::Notification(notification) => Some(notification.as_ref()),
                _ => None,
            });
        let candidates = events.clone().flat_map(|event| {
            let (single, turn) = match event.native_notification() {
                ServerNotification::ItemCompleted(n) => (Some((n.turn_id.as_str(), &n.item)), None),
                ServerNotification::TurnCompleted(n) => (None, Some(&n.turn)),
                _ => (None, None),
            };
            single.into_iter().chain(
                turn.into_iter()
                    .flat_map(|turn| turn.items.iter().map(|item| (turn.id.as_str(), item))),
            )
        });
        let candidates = candidates.chain(
            store
                .turns
                .iter()
                .rev()
                .flat_map(|turn| turn.items.iter().map(|item| (turn.id.as_str(), item))),
        );
        let mut matched: Option<Self> = None;
        for (turn, item) in candidates.filter(|(turn, item)| source.matches(turn, item)) {
            if events.clone().any(|event| {
                matches!(event.native_notification(), ServerNotification::StreamItemsDiscarded(n)
                    if n.turn_id == turn && n.item_ids.iter().any(|id| id == item.id()))
            }) {
                continue;
            }
            let location = matched.get_or_insert(Self {
                turn,
                item: item.id(),
                started_at_ms: None,
                completed_at_ms: None,
            });
            if location.turn != turn {
                return None;
            }
            location.started_at_ms = location
                .started_at_ms
                .or(item.started_at_ms.filter(|at| *at > 0));
            location.completed_at_ms = location
                .completed_at_ms
                .or(item.completed_at_ms.filter(|at| *at > 0));
        }
        matched
    }

    fn citation(&self, backend: &AppServerTarget, thread: ThreadId) -> Option<String> {
        let scope = if let Some(alias) = ssh_alias(backend) {
            format!("SSH {}", alias.as_str())
        } else if backend.uses_remote_workspace() {
            // Other remote targets have no safe, configured name to share.
            return None;
        } else {
            "local".to_owned()
        };
        let completion = self
            .completed_at_ms
            .and_then(DateTime::from_timestamp_millis);
        let start = self.started_at_ms.and_then(DateTime::from_timestamp_millis);
        let timestamp = completion
            .map(|time| ("Completed", time))
            .or_else(|| start.map(|time| ("Started", time)))
            .map_or_default(|(label, time)| {
                format!(
                    "\n{label}: {}",
                    time.to_rfc3339_opts(SecondsFormat::AutoSi, true)
                )
            });
        Some(format!(
            "Thread: {thread} ({scope})\nTurn: {}\nItem: {}{timestamp}",
            self.turn.escape_debug(),
            self.item.escape_debug(),
        ))
    }
}

impl App {
    fn transcript_reference(&self, server: &AppServerSession) -> Result<String, &'static str> {
        let source = self
            .transcript_view
            .copy_target_cell()
            .and_then(|cell| ItemSource::of(cell.as_ref()))
            .ok_or(NO_SAVED_ITEM)?;
        let thread = self.current_displayed_thread_id().ok_or(NO_SAVED_ITEM)?;
        if !self.retained_thread_on_backend(thread, server.backend_id()) {
            return Err(NO_SAVED_ITEM);
        }
        let store = self.thread_event_channels[&thread]
            .store
            .try_lock()
            .map_err(|_| "Transcript is updating; try again")?;
        if !store
            .session
            .as_ref()
            .is_some_and(|session| session.thread_id == thread && session.rollout_path.is_some())
        {
            return Err(NO_SAVED_ITEM);
        }
        SavedItem::resolve(&store, source)
            .and_then(|item| item.citation(&self.app_server_target, thread))
            .ok_or(NO_SAVED_ITEM)
    }

    pub(super) fn refresh_transcript_reference_preview(&mut self, server: &AppServerSession) {
        if self.transcript_view.copy_target_cell().is_some() {
            let preview = self.transcript_reference(server).ok().map(Ok);
            self.transcript_view.set_copy_reference_preview(preview);
        }
    }

    pub(super) fn copy_transcript_reference(&mut self, tui: &mut Tui, server: &AppServerSession) {
        let reference = self.transcript_reference(server);
        if let Ok(text) = &reference {
            let result = tui.copy_transcript_selection(text, CopyFormat::PlainText);
            self.transcript_view
                .show_copy_feedback(&result, text.chars().count());
        }
        self.transcript_view
            .set_copy_reference_preview(Some(reference));
    }
}

#[cfg(test)]
mod tests {
    use codex_app_server_client::RemoteAppServerEndpoint;
    use codex_app_server_protocol::ItemCompletedNotification;
    use codex_app_server_protocol::StreamItemsDiscardedNotification;
    use color_eyre::eyre::OptionExt as _;
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn reference_uses_the_recorded_location_not_the_displayed_prose() -> color_eyre::Result<()> {
        let thread = ThreadId::new();
        let item = ThreadItemPayload::AgentMessage {
            file_environment: None,
            id: "agent-reply".into(),
            text: "Private reply".into(),
            phase: None,
            memory_citation: None,
            moderation: None,
            delivery: None,
            questions: None,
        };
        let mut history = ThreadEventStore::new(8);
        history.push_notification(ServerNotification::ItemCompleted(
            ItemCompletedNotification::new(
                thread.to_string(),
                "older-turn".into(),
                item,
                Some(1_700_000_000_000),
                1_700_000_000_123,
            ),
        ));
        let location = SavedItem::resolve(&history, ItemSource::Agent("agent-reply"))
            .ok_or_eyre("missing saved reply")?;
        let local = location
            .citation(&AppServerTarget::Embedded, thread)
            .ok_or_eyre("missing local citation")?;
        assert_eq!(
            local,
            format!(
                "Thread: {thread} (local)\nTurn: older-turn\nItem: agent-reply\nCompleted: 2023-11-14T22:13:20.123Z"
            )
        );
        let ssh = AppServerTarget::Remote {
            endpoint: RemoteAppServerEndpoint::Ssh {
                alias: "worker".parse()?,
            },
        };
        assert_eq!(
            location
                .citation(&ssh, thread)
                .ok_or_eyre("missing SSH citation")?,
            local.replace("(local)", "(SSH worker)")
        );

        history.push_notification(ServerNotification::StreamItemsDiscarded(
            StreamItemsDiscardedNotification {
                thread_id: thread.to_string(),
                turn_id: "older-turn".into(),
                item_ids: vec!["agent-reply".into()],
            },
        ));
        assert!(SavedItem::resolve(&history, ItemSource::Agent("agent-reply")).is_none());
        Ok(())
    }
}
