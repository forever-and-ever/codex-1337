use super::thread_processor::ThreadRequestProcessor;
use super::thread_processor::thread_read_view_error;
use crate::error_code::internal_error;
use crate::error_code::invalid_request;
use crate::outgoing_message::ThreadScopedOutgoingMessageSender;
use codex_app_server_protocol::ClientResponsePayload;
use codex_app_server_protocol::JSONRPCErrorError;
use codex_app_server_protocol::ServerNotification;
use codex_app_server_protocol::ThreadPinsReadParams;
use codex_app_server_protocol::ThreadPinsReadResponse;
use codex_app_server_protocol::ThreadPinsUpdatedNotification;
use codex_protocol::ThreadId;
use codex_protocol::pins::ThreadPinsUpdatedEvent;

impl ThreadRequestProcessor {
    pub(crate) async fn thread_pins_read(
        &self,
        params: ThreadPinsReadParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        let thread_id = ThreadId::from_string(&params.thread_id)
            .map_err(|error| invalid_request(format!("invalid thread id: {error}")))?;

        let board = if let Ok(thread) = self.thread_manager.get_thread(thread_id).await {
            thread.read_pins().await
        } else {
            self.read_stored_thread_for_read(thread_id, /*include_history*/ false)
                .await
                .map_err(thread_read_view_error)?
                .ok_or_else(|| invalid_request(format!("thread not loaded: {thread_id}")))?;
            let state_db = self
                .state_db
                .as_ref()
                .ok_or_else(|| internal_error("durable pinned text unavailable"))?;
            state_db.read_pins(thread_id).await
        }
        .map_err(|error| internal_error(format!("failed to read pinned text: {error}")))?;

        Ok(Some(ThreadPinsReadResponse { board }.into()))
    }
}

pub(crate) async fn publish_thread_pins(
    outgoing: &ThreadScopedOutgoingMessageSender,
    subscription_thread_id: ThreadId,
    update: ThreadPinsUpdatedEvent,
) {
    let ThreadPinsUpdatedEvent { thread_id, board } = update;
    if thread_id != subscription_thread_id {
        tracing::error!(%thread_id, %subscription_thread_id, "refusing to publish pinned text on another thread");
        return;
    }
    outgoing
        .send_server_notification(ServerNotification::ThreadPinsUpdated(
            ThreadPinsUpdatedNotification {
                thread_id: thread_id.to_string(),
                board,
            },
        ))
        .await;
}
