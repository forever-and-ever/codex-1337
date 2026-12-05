use super::OutgoingMessageSender;
use codex_protocol::ThreadId;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;

#[derive(Default)]
pub(super) struct RewindRequestFences(Arc<Mutex<HashSet<ThreadId>>>);

impl RewindRequestFences {
    pub(super) fn contains(&self, thread_id: ThreadId) -> bool {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&thread_id)
    }
}

#[must_use = "the reservation fences new requests until dropped"]
pub(crate) struct RewindRequestFence {
    thread_id: ThreadId,
    fences: Arc<Mutex<HashSet<ThreadId>>>,
}

impl Drop for RewindRequestFence {
    fn drop(&mut self) {
        self.fences
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.thread_id);
    }
}

impl OutgoingMessageSender {
    pub(crate) async fn fence_requests_for_rewind(
        &self,
        thread_id: ThreadId,
    ) -> Option<RewindRequestFence> {
        // Callback registration checks the fence while holding this same lock.
        let callbacks = self.request_id_to_callback.lock().await;
        if callbacks
            .values()
            .any(|callback| callback.thread_id == Some(thread_id))
        {
            return None;
        }
        self.rewind_fences
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(thread_id)
            .then(|| RewindRequestFence {
                thread_id,
                fences: Arc::clone(&self.rewind_fences.0),
            })
    }
}
