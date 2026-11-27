//! The permit leases the client itself, not a lock guard, to exactly one observer operation.

use codex_app_server_client::RemoteAppServerClient;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use tokio::sync::OwnedSemaphorePermit;
use tokio::sync::Semaphore;

#[derive(Clone)]
pub(super) struct ObserverConnection(Arc<Slot>);

struct Slot {
    available: Arc<Semaphore>,
    client: Mutex<Option<RemoteAppServerClient>>,
}

impl Default for ObserverConnection {
    fn default() -> Self {
        Self::new(None)
    }
}

impl ObserverConnection {
    pub(super) fn new(client: Option<RemoteAppServerClient>) -> Self {
        Self(Arc::new(Slot {
            available: Arc::new(Semaphore::new(1)),
            client: Mutex::new(client),
        }))
    }

    pub(super) async fn lease(self) -> Option<ObserverConnectionLease> {
        let permit = Arc::clone(&self.0.available).acquire_owned().await.ok()?;
        Some(self.checkout(permit))
    }

    pub(super) fn try_lease(self) -> Option<ObserverConnectionLease> {
        let permit = Arc::clone(&self.0.available).try_acquire_owned().ok()?;
        Some(self.checkout(permit))
    }

    fn checkout(self, permit: OwnedSemaphorePermit) -> ObserverConnectionLease {
        let client = self
            .0
            .client
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        ObserverConnectionLease {
            slot: self.0,
            client,
            _permit: permit,
        }
    }
}

pub(super) struct ObserverConnectionLease {
    slot: Arc<Slot>,
    pub(super) client: Option<RemoteAppServerClient>,
    _permit: OwnedSemaphorePermit,
}

impl Drop for ObserverConnectionLease {
    fn drop(&mut self) {
        *self
            .slot
            .client
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = self.client.take();
    }
}
