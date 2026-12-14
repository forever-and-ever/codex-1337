//! A loaded thread owns one dispatcher, even when several services address it.
//! An edit must exclude that dispatcher or hold the unloaded thread's writer lock.

use std::sync::Arc;
use std::sync::Weak;

use codex_core::CodexThread;
use codex_protocol::ThreadId;
use codex_thread_store::LocalThreadStore;
use codex_thread_store::ThreadStoreError;
use tokio::sync::Mutex;
use tokio::sync::OwnedMutexGuard;

use super::QueueServiceError;
use super::QueuedItemService;

#[derive(Default)]
struct Gate(Arc<Mutex<Weak<String>>>);

pub(super) struct Dispatch<'a> {
    pub(super) thread: &'a CodexThread,
    claim: OwnedMutexGuard<Weak<String>>,
}

impl<'a> Dispatch<'a> {
    async fn lock(thread: &'a CodexThread) -> Self {
        let gate = thread.thread_extension_data().get_or_init(Gate::default);
        Self {
            thread,
            claim: Arc::clone(&gate.0).lock_owned().await,
        }
    }

    // StartIfIdle admits at most one queue row. Its cleanup owns the sole
    // strong reference, so dropping an unaccepted start needs no bookkeeping.
    pub(super) fn claim(&mut self, id: &str) -> Option<Arc<String>> {
        if self.claimed() {
            return None;
        }
        let claim = Arc::new(id.to_owned());
        *self.claim = Arc::downgrade(&claim);
        Some(claim)
    }

    pub(super) fn claimed(&self) -> bool {
        self.claim.strong_count() != 0
    }

    pub(super) fn gate(&self) -> Arc<Mutex<Weak<String>>> {
        Arc::clone(OwnedMutexGuard::mutex(&self.claim))
    }
}

impl QueuedItemService {
    pub(super) async fn dispatch<'t>(
        &self,
        thread: &'t CodexThread,
    ) -> Result<Dispatch<'t>, QueueServiceError> {
        let dispatch = Dispatch::lock(thread).await;
        if let Some(manager) = self.thread_manager.upgrade() {
            let current = manager
                .get_thread(thread.startup_metadata().thread_id)
                .await?;
            if !std::ptr::eq(current.as_ref(), thread) {
                return Err(conflict(
                    "queue start belongs to a previous thread instance",
                ));
            }
        } else if !self.thread_manager.ptr_eq(&Weak::new()) {
            return Err(conflict("queue owner is shutting down"));
        }
        Ok(dispatch)
    }

    /// Keep the permit until SQLite finishes, even if the requester disconnects
    /// after the write has been enqueued on SQLite's worker.
    pub(super) async fn edit<I, T, F>(
        &self,
        thread_id: ThreadId,
        rows: I,
        write: impl FnOnce(Self, ThreadId, I) -> F,
    ) -> Result<T, QueueServiceError>
    where
        I: AsRef<[String]>,
        T: Send + 'static,
        F: Future<Output = Result<T, QueueServiceError>> + Send + 'static,
    {
        let ids = rows.as_ref();
        let Some(manager) = self.thread_manager.upgrade() else {
            // Only a standalone storage client has no thread registry. A server
            // losing its registry at shutdown must not fall back to that mode.
            if self.thread_manager.ptr_eq(&Weak::new()) {
                return write(self.clone(), thread_id, rows).await;
            }
            return Err(conflict("queue owner is shutting down"));
        };
        let loaded = manager.get_thread(thread_id).await.ok();
        let gate = if let Some(thread) = &loaded {
            let dispatch = Dispatch::lock(thread).await;
            if let Some(claim) = dispatch.claim.upgrade()
                && ids.contains(&claim)
            {
                return Err(ThreadStoreError::InvalidRequest {
                    message: format!("queued submission is being dispatched: {claim}"),
                }
                .into());
            }
            for id in ids {
                if thread.queued_input_turn_id(id).await?.is_some() {
                    return Err(ThreadStoreError::InvalidRequest {
                        message: format!("queued submission was already handled: {id}"),
                    }
                    .into());
                }
            }
            Some(dispatch.claim)
        } else {
            None
        };
        let store = manager.thread_store();
        let writer = if let Some(local) = store.as_any().downcast_ref::<LocalThreadStore>() {
            Some(
                local
                    .reserve_queue_edit(thread_id, loaded.is_some(), ids)
                    .await?,
            )
        } else if loaded.is_none() {
            return Err(conflict(
                "cannot verify queue receipts for an unloaded thread",
            ));
        } else {
            None
        };
        if let Some(thread) = loaded
            && !Arc::ptr_eq(&thread, &manager.get_thread(thread_id).await?)
        {
            return Err(conflict("thread changed while editing its queue"));
        }
        let write = write(self.clone(), thread_id, rows);
        tokio::spawn(async move {
            let _lease = (gate, writer);
            write.await
        })
        .await
        .map_err(|error| ThreadStoreError::Internal {
            message: format!("queue edit task failed: {error}"),
        })?
    }
}

fn conflict(message: &str) -> QueueServiceError {
    ThreadStoreError::Conflict {
        message: message.to_owned(),
    }
    .into()
}
