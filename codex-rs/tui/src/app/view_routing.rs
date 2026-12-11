//! Widget callbacks carry a return address distinct from the conversation ID.

use super::App;
use crate::app_event::AppEvent;
use crate::app_event_sender::AppEventSender;
use crate::app_server_session::AppServerSession;
use crate::backend_id::BackendId;
use uuid::Uuid;

impl App {
    pub(super) fn backend_completion_sender(&mut self, owner: BackendId) -> AppEventSender {
        let generation = *self
            .backend_event_generations
            .entry(owner)
            .or_insert_with(Uuid::new_v4);
        self.app_event_tx.for_connection(owner, generation)
    }

    pub(super) fn forget_backend_completions(&mut self, owner: BackendId) {
        self.backend_event_generations.remove(&owner);
    }

    pub(super) fn accept_backend_completion(
        &self,
        server: &AppServerSession,
        event: AppEvent,
    ) -> Option<AppEvent> {
        match event {
            AppEvent::BackendCompletion {
                backend_id,
                generation,
                event,
            } if server.backend_id() == backend_id
                && self.backend_event_generations.get(&backend_id) == Some(&generation) =>
            {
                Some(*event)
            }
            AppEvent::BackendCompletion { .. } => None,
            event => Some(event),
        }
    }

    pub(super) async fn route_thread_view_event(
        &mut self,
        server: &AppServerSession,
        event: AppEvent,
    ) -> Option<AppEvent> {
        let AppEvent::ThreadViewEvent { view_id, event } = event else {
            return Some(event);
        };
        if self.chat_widget.view_id() == &view_id {
            return Some(*event);
        }
        if self
            .background_voice
            .as_deref()
            .is_some_and(|owner| owner.view_id() == &view_id)
            && event.is_allowed_from_parked_voice()
        {
            return Some(*event);
        }
        // Consent is bound to a request and backend; typed input belongs to the old
        // editor even if this widget was replaced by another view of the same thread.
        match &*event {
            AppEvent::SubmitThreadOp { thread_id, op }
                if view_id.backend_id == Some(server.backend_id())
                    && self.retained_thread_on_backend(*thread_id, server.backend_id()) =>
            {
                if matches!(op, crate::app_command::AppCommand::UserTurn { .. }) {
                    self.recover_captured_user_turn(*thread_id, op).await;
                    return None;
                }
                Some(*event)
            }
            AppEvent::AppendMessageHistoryEntry { .. } => Some(*event),
            _ => None,
        }
    }
}
