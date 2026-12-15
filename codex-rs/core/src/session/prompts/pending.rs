//! One registration per live prompt. Withdrawal and acceptance race to remove
//! the same entry. Only the winner can use the payload.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::PoisonError;
use std::sync::Weak;

use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use tokio_util::sync::DropGuard;
use uuid::Uuid;

use super::Prompts;
use crate::session::Session;

use super::slots::Slot;
use super::slots::claim;
use super::slots::park;

struct Entry<T> {
    value: T,
    _withdraw: DropGuard,
}

type Entries<T> = HashMap<u128, Slot<Entry<T>, CancellationToken>>;

pub(in crate::session) struct Pending<T>(Mutex<Entries<T>>);

impl<T> Default for Pending<T> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<T> Pending<T> {
    fn entries(&self) -> MutexGuard<'_, Entries<T>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(in crate::session) fn register<R>(
        self: &Arc<Self>,
        build: impl FnOnce(oneshot::Sender<R>) -> T,
    ) -> Wait<T, R> {
        let id = Uuid::new_v4();
        let (sender, receiver) = oneshot::channel();
        let closed = CancellationToken::new();
        let entry = Entry {
            value: build(sender),
            _withdraw: closed.clone().drop_guard(),
        };
        assert!(
            park(&mut self.entries(), id.as_u128(), entry, closed.clone()),
            "duplicate live prompt UUID"
        );
        Wait {
            id,
            entries: Arc::downgrade(self),
            receiver,
            closed,
        }
    }

    pub(in crate::session) fn bind(&self, id: Uuid) -> Option<CancellationToken> {
        self.entries().get_mut(&id.as_u128())?.bind()
    }

    pub(in crate::session) fn take(&self, id: Uuid) -> Option<T> {
        Some(claim(&mut self.entries(), id.as_u128())?.value)
    }

    /// Direct in-process Op callers do not bind callbacks. Never resolve a
    /// bound wait by display label, or guess between matching direct waits.
    pub(super) fn take_direct(&self, matches: impl Fn(&T) -> bool) -> Option<T> {
        let mut entries = self.entries();
        let mut candidates = entries
            .iter()
            .filter(|(_, slot)| slot.unbound() && matches(&slot.owner.value));
        let id = *candidates.next()?.0;
        if candidates.next().is_some() {
            return None;
        }
        Some(claim(&mut entries, id)?.value)
    }

    pub(in crate::session) fn clear(&self) {
        let entries = std::mem::take(&mut *self.entries());
        drop(entries);
    }
}

pub(in crate::session) struct Wait<T, R> {
    pub(in crate::session) id: Uuid,
    entries: Weak<Pending<T>>,
    receiver: oneshot::Receiver<R>,
    closed: CancellationToken,
}

impl<T, R> Wait<T, R> {
    pub(in crate::session) async fn recv(
        mut self,
        session: &Session,
        family: fn(&Prompts) -> &Pending<T>,
    ) -> Option<R> {
        tokio::select! {
            biased;
            result = &mut self.receiver => return result.ok(),
            () = self.closed.cancelled() => {}
        }
        // If the host lost its callback, release the waiter. An accepted answer
        // already owns the sender. A detached turn releases it during abort.
        let abandoned = session
            .active_turn
            .lock()
            .await
            .as_ref()
            .and_then(|turn| family(&turn.prompts).take(self.id));
        drop(abandoned);
        (&mut self.receiver).await.ok()
    }
}

impl<T, R> Drop for Wait<T, R> {
    fn drop(&mut self) {
        if let Some(entries) = self.entries.upgrade() {
            entries.take(self.id);
        }
    }
}
