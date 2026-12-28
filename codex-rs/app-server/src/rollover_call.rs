//! The event loop grants this capability only to a managed process with
//! an idle upgrade pending. The normal request permit fences the call
//! against the end of that process's admission window.

use crate::message_processor::MessageProcessor;
use codex_app_server_protocol::ServerRolloverCallResponse;
use codex_core::ThreadManager;
use std::sync::OnceLock;
use std::sync::Weak;

#[derive(Default)]
pub(crate) struct RolloverCall(OnceLock<Weak<ThreadManager>>);

impl MessageProcessor {
    #[cfg(unix)]
    pub(crate) fn enable_rollover_call(&self) {
        self.rollover_call.0.get_or_init(|| self.thread_manager());
    }

    pub(crate) async fn call_for_rollover(&self) -> ServerRolloverCallResponse {
        let Some(manager) = self.rollover_call.0.get().and_then(Weak::upgrade) else {
            return ServerRolloverCallResponse::NotPending;
        };
        let mut invited = 0;
        for id in manager.list_thread_ids().await {
            if let Ok(thread) = manager.get_thread(id).await
                && let Some(turn) = thread.current_turn_id().await
                && thread.invite_rollover(&turn).await
            {
                invited += 1;
            }
        }
        ServerRolloverCallResponse::Pending { invited }
    }
}
