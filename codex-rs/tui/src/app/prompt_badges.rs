//! Fetch branch decorations for the displayed conversation, independently of history paging.

use codex_app_server_client::TypedRequestError;
use codex_app_server_protocol::ServerNotification;
use codex_app_server_protocol::ThreadBranchesReadParams;
use codex_app_server_protocol::ThreadBranchesReadResponse;
use codex_app_server_protocol::ThreadItemPayload;
use codex_protocol::ThreadId;
use uuid::Uuid;

use super::App;
use super::AppServerSession;
use super::thread_events::ConnectionEpoch;
use super::tui;
use crate::app_event::AppEvent;
use crate::app_server_session::is_method_unsupported;
use crate::app_server_session::typed_requests::SessionRpc;

#[derive(Default)]
pub(super) enum BadgeRequest {
    #[default]
    None,
    Unsupported(ConnectionEpoch),
    Scoped(BadgeRead),
}

pub(super) struct BadgeRead {
    thread_id: ThreadId,
    epoch: ConnectionEpoch,
    phase: Phase,
}

#[derive(Clone, Copy)]
enum Attempt {
    Refresh,
    Retry,
}

#[derive(Clone, Copy)]
enum Phase {
    Due(Attempt),
    Reading {
        id: Uuid,
        attempt: Attempt,
        user_arrived: bool,
    },
    WaitForUser(Attempt),
    Settled,
}

impl Phase {
    fn start(&mut self) -> Option<Uuid> {
        let Self::Due(attempt) = *self else {
            return None;
        };
        let id = Uuid::new_v4();
        *self = Self::Reading {
            id,
            attempt,
            user_arrived: false,
        };
        Some(id)
    }

    fn user_arrived(&mut self) {
        match self {
            Self::WaitForUser(attempt) => *self = Self::Due(*attempt),
            Self::Reading { user_arrived, .. } => *user_arrived = true,
            _ => {}
        }
    }

    fn after_user(attempt: Attempt, user_arrived: bool) -> Self {
        if user_arrived {
            Self::Due(attempt)
        } else {
            Self::WaitForUser(attempt)
        }
    }
}

impl App {
    pub(super) fn request_prompt_badges(&mut self, app_server: &mut AppServerSession) {
        if self.reconnect.offline {
            return;
        }
        let Some(thread_id) = self.current_displayed_thread_id() else {
            return;
        };
        let epoch = self.reconnect.connection_epoch;
        match &self.badge_request {
            BadgeRequest::Unsupported(current) if *current == epoch => return,
            BadgeRequest::Scoped(read) if read.thread_id == thread_id && read.epoch == epoch => {}
            _ => {
                self.transcript_view.set_prompt_variants(&[]);
                self.badge_request = BadgeRequest::Scoped(BadgeRead {
                    thread_id,
                    epoch,
                    phase: Phase::Due(Attempt::Refresh),
                });
            }
        }
        let BadgeRequest::Scoped(read) = &mut self.badge_request else {
            return;
        };
        let Some(id) = read.phase.start() else {
            return;
        };
        let request_id = app_server.next_request_id();
        let handle = app_server.request_handle();
        let events = self.app_event_tx.clone();
        tokio::spawn(async move {
            let result = handle
                .thread_branches_read(
                    request_id,
                    ThreadBranchesReadParams {
                        thread_id: thread_id.to_string(),
                        leaf_id: None,
                    },
                )
                .await;
            events.send(AppEvent::PromptBadgesLoaded { id, result });
        });
    }

    pub(super) fn accept_prompt_badges(
        &mut self,
        tui: &mut tui::Tui,
        id: Uuid,
        result: Result<ThreadBranchesReadResponse, TypedRequestError>,
    ) {
        let displayed = self.current_displayed_thread_id();
        let BadgeRequest::Scoped(read) = &mut self.badge_request else {
            return;
        };
        let Phase::Reading {
            id: pending,
            attempt,
            user_arrived,
        } = read.phase
        else {
            return;
        };
        if id != pending
            || displayed != Some(read.thread_id)
            || self.reconnect.connection_epoch != read.epoch
        {
            return;
        }
        match result {
            Ok(response) => {
                // Only a head other than the last conversed leaf could become a new version
                // on the next admission. If that admission raced this read, resolve it now.
                read.phase = if response.live.leaf_id == response.latest_leaf_id {
                    Phase::Settled
                } else {
                    Phase::after_user(Attempt::Refresh, user_arrived)
                };
                self.transcript_view.set_prompt_variants(&response.splits);
            }
            Err(TypedRequestError::Server { method, source })
                if is_method_unsupported(&source, &method) =>
            {
                self.badge_request = BadgeRequest::Unsupported(read.epoch);
                self.transcript_view.set_prompt_variants(&[]);
            }
            Err(error) => {
                tracing::debug!(thread_id = %read.thread_id, %error, "prompt variants unavailable");
                // A fresh thread may not yet have durable history. Try once on its first
                // subsequent user receipt, rather than once per draw or user prompt.
                read.phase = match attempt {
                    Attempt::Refresh => Phase::after_user(Attempt::Retry, user_arrived),
                    Attempt::Retry => Phase::Settled,
                };
                self.transcript_view.set_prompt_variants(&[]);
            }
        }
        tui.frame_requester().schedule_frame();
    }

    pub(super) fn invalidate_prompt_badges(&mut self) {
        if let BadgeRequest::Scoped(read) = &mut self.badge_request {
            read.phase = Phase::Due(Attempt::Refresh);
        }
    }

    pub(super) fn invalidate_prompt_badges_on(&mut self, notification: &ServerNotification) {
        let displayed = self.current_displayed_thread_id();
        let is_displayed = |thread: &str| {
            ThreadId::from_string(thread).is_ok_and(|thread_id| displayed == Some(thread_id))
        };
        match notification {
            ServerNotification::ThreadReverted(reverted) if is_displayed(&reverted.thread_id) => {
                self.invalidate_prompt_badges();
            }
            ServerNotification::ItemCompleted(item)
                if matches!(item.item.payload, ThreadItemPayload::UserMessage { .. })
                    && is_displayed(&item.thread_id)
                    && let BadgeRequest::Scoped(read) = &mut self.badge_request
                    && displayed == Some(read.thread_id)
                    && read.epoch == self.reconnect.connection_epoch =>
            {
                read.phase.user_arrived();
            }
            _ => {}
        }
    }
}

#[cfg(test)]
#[path = "prompt_badges_tests.rs"]
mod tests;
