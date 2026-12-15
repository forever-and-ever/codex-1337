//! Project the durable queue into the existing pending-input controls.

use super::App;
use crate::app_command::PendingSteerCancelAction;
use crate::app_event::AppEvent;
use crate::app_server_session::AppServerSession;
use crate::chatwidget::queued_message_text;
use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::QueuedSubmission;
use codex_app_server_protocol::RequestId;
use codex_app_server_protocol::ThreadQueueDeleteParams;
use codex_app_server_protocol::ThreadQueueDeleteResponse;
use codex_app_server_protocol::ThreadQueueListParams;
use codex_app_server_protocol::ThreadQueueListResponse;
use codex_protocol::ThreadId;
use std::collections::HashMap;
use std::collections::HashSet;
use std::time::Duration;
use uuid::Uuid;

mod removal;

#[derive(Default)]
pub(super) struct QueuedMessages {
    reads: HashMap<ThreadId, Uuid>,
    read_again: HashSet<ThreadId>,
    mutations: HashMap<u128, removal::Removal>,
}

impl QueuedMessages {
    pub(super) fn has_pending_removals(&self) -> bool {
        !self.mutations.is_empty()
    }

    pub(super) fn begin(
        &mut self,
        thread: ThreadId,
        request: Uuid,
        item: &QueuedSubmission,
        action: PendingSteerCancelAction,
    ) -> bool {
        let edit = match action {
            PendingSteerCancelAction::Edit => {
                let Some(text) = queued_message_text(item) else {
                    return false;
                };
                Some(text)
            }
            PendingSteerCancelAction::Remove => None,
        };
        removal::begin(
            &mut self.mutations,
            thread.as_u128(),
            removal::Removal {
                item: item.id.clone(),
                request: request.as_u128(),
                edit,
            },
        )
    }

    /// Drops every operation started on the current connection and returns the edits whose
    /// outcome is unknown, so they can return to their drafts; nothing is resubmitted.
    pub(super) fn retire(&mut self) -> Vec<(ThreadId, String)> {
        self.reads.clear();
        self.read_again.clear();
        self.mutations
            .drain()
            .filter_map(|(thread_id, mutation)| {
                mutation
                    .recover(None)
                    .map(|text| (ThreadId::from_u128(thread_id), text))
            })
            .collect()
    }
}

#[derive(Debug)]
pub(crate) enum QueueEvent {
    Refresh(ThreadId),
    Loaded {
        request: Uuid,
        thread_id: ThreadId,
        result: Result<Vec<QueuedSubmission>, String>,
    },
    Remove {
        thread_id: ThreadId,
        item: QueuedSubmission,
        action: PendingSteerCancelAction,
    },
    Removed {
        request: Uuid,
        thread_id: ThreadId,
        result: Result<bool, String>,
    },
}

impl App {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "MAX_QUEUE_ITEMS is the server-defined 100-item cap, below u32::MAX."
    )]
    pub(super) async fn handle_queue_event(
        &mut self,
        server: &AppServerSession,
        event: QueueEvent,
    ) {
        match event {
            QueueEvent::Refresh(thread_id) => {
                if self.queued_messages.reads.contains_key(&thread_id) {
                    self.queued_messages.read_again.insert(thread_id);
                    return;
                }
                let request = Uuid::new_v4();
                self.queued_messages.reads.insert(thread_id, request);
                let handle = server.request_handle();
                let events = self.app_event_tx.clone();
                tokio::spawn(async move {
                    let result = tokio::time::timeout(
                        Duration::from_secs(/*secs*/ 15),
                        handle.request_typed::<ThreadQueueListResponse>(
                            ClientRequest::ThreadQueueList {
                                request_id: RequestId::String(format!("queue-list-{request}")),
                                params: ThreadQueueListParams {
                                    thread_id: thread_id.to_string(),
                                    cursor: None,
                                    limit: Some(codex_state::MAX_QUEUE_ITEMS as u32),
                                },
                            },
                        ),
                    )
                    .await
                    .map_err(|_| "Queue refresh timed out".to_string())
                    .and_then(|result| {
                        result
                            .map(|page| page.data)
                            .map_err(|error| error.to_string())
                    });
                    events.send(AppEvent::Queue(QueueEvent::Loaded {
                        request,
                        thread_id,
                        result,
                    }));
                });
            }
            QueueEvent::Loaded {
                request,
                thread_id,
                result,
            } => {
                if self.queued_messages.reads.get(&thread_id) != Some(&request) {
                    return;
                }
                self.queued_messages.reads.remove(&thread_id);
                if self.chat_widget.thread_id() == Some(thread_id) {
                    match result {
                        Ok(items) => self.chat_widget.update_server_queue(
                            items,
                            self.queued_messages
                                .mutations
                                .contains_key(&thread_id.as_u128()),
                        ),
                        Err(error) => {
                            tracing::warn!(%thread_id, %error, "could not refresh queued messages");
                        }
                    }
                }
                if self.queued_messages.read_again.remove(&thread_id) {
                    self.app_event_tx
                        .send(AppEvent::Queue(QueueEvent::Refresh(thread_id)));
                }
            }
            QueueEvent::Remove {
                thread_id,
                item,
                action,
            } => {
                let request = Uuid::new_v4();
                if !self
                    .queued_messages
                    .begin(thread_id, request, &item, action)
                {
                    return;
                }
                let queued_submission_id = item.id;
                if self.chat_widget.thread_id() == Some(thread_id) {
                    self.chat_widget.project_server_queue_mutation(true);
                }
                let handle = server.request_handle();
                let events = self.app_event_tx.clone();
                tokio::spawn(async move {
                    let result = tokio::time::timeout(
                        Duration::from_secs(/*secs*/ 15),
                        handle.request_typed::<ThreadQueueDeleteResponse>(
                            ClientRequest::ThreadQueueDelete {
                                request_id: RequestId::String(format!("queue-remove-{request}")),
                                params: ThreadQueueDeleteParams {
                                    thread_id: thread_id.to_string(),
                                    queued_submission_id,
                                },
                            },
                        ),
                    )
                    .await
                    .map_err(|_| "Queue cancellation timed out".to_string())
                    .and_then(|result| {
                        result
                            .map(|response| response.deleted)
                            .map_err(|error| error.to_string())
                    });
                    events.send(AppEvent::Queue(QueueEvent::Removed {
                        request,
                        thread_id,
                        result,
                    }));
                });
            }
            QueueEvent::Removed {
                request,
                thread_id,
                result,
            } => {
                let Some(removal) = removal::claim(
                    &mut self.queued_messages.mutations,
                    thread_id.as_u128(),
                    request.as_u128(),
                ) else {
                    return;
                };
                // Ignore any pre-cancellation snapshot still in flight.
                self.queued_messages.reads.remove(&thread_id);
                self.queued_messages.read_again.remove(&thread_id);
                // An uncertain acknowledgement must not lose an explicitly requested draft.
                // Never submit it automatically: the original may already have been sent.
                if self.chat_widget.thread_id() == Some(thread_id) {
                    self.chat_widget
                        .finish_server_queue_removal(&removal.item, &result);
                }
                if let Some(text) = removal.recover(result.as_ref().ok().copied()) {
                    self.restore_message_edits(thread_id, vec![text.into()])
                        .await;
                }
                if let Err(error) = result {
                    self.chat_widget.add_error_message(format!("Could not confirm queue cancellation for {thread_id}: {error}. Any requested edit was recovered as a draft; check before resending."));
                }
                self.app_event_tx
                    .send(AppEvent::Queue(QueueEvent::Refresh(thread_id)));
            }
        }
    }
}
