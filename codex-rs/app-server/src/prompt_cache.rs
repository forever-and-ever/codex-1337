//! Passive prompt-cache estimates survive thread unload, not server restart.
#![expect(
    clippy::expect_used,
    reason = "Registry poisoning is a fatal coordinator invariant violation."
)]
use crate::outgoing_message::ConnectionId;
use crate::outgoing_message::OutgoingMessageSender;
use codex_app_server_protocol::PromptCacheEstimate;
use codex_app_server_protocol::ServerNotification;
use codex_app_server_protocol::ThreadPromptCacheMissedNotification;
use codex_app_server_protocol::ThreadPromptCacheUpdatedNotification;
use codex_core::CompletedRequest;
use codex_core::PromptCacheObserver;
use codex_core::RequestStart;
use codex_protocol::ThreadId;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;
use std::time::SystemTime;
use tokio::sync::mpsc;
use tokio_util::task::AbortOnDropHandle;

/// Cheap handle onto the server's prompt-cache registry.
#[derive(Clone)]
pub(crate) struct PromptCache(Arc<Shared>);

pub(crate) type PromptCacheWorker = AbortOnDropHandle<()>;

struct Shared {
    registry: Mutex<HashMap<ThreadId, Entry>>,
    publish: mpsc::UnboundedSender<Publication>,
}

impl fmt::Debug for Shared {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PromptCache").finish_non_exhaustive()
    }
}

/// Publications keep one order, so a targeted snapshot never overtakes a later broadcast.
enum Publication {
    Broadcast(ServerNotification),
    To(ConnectionId, ServerNotification),
}

#[derive(Default)]
struct Entry {
    /// Invalidations seen; a completion quoting an older epoch describes a stale prefix.
    epoch: u64,
    lease: Option<(RequestStart, Duration)>,
}

impl Entry {
    fn view(&self) -> PromptCacheEstimate {
        match self.lease {
            Some((start, ttl)) if start.age() < ttl => PromptCacheEstimate::Warm {
                expires_at: unix_seconds(start.wall() + ttl),
            },
            _ => PromptCacheEstimate::Cold,
        }
    }
}

impl PromptCache {
    pub(crate) fn spawn(outgoing: Arc<OutgoingMessageSender>) -> (Self, PromptCacheWorker) {
        let (publish, mut publications) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared {
            registry: Mutex::default(),
            publish,
        });
        let publisher = tokio::spawn(async move {
            while let Some(publication) = publications.recv().await {
                match publication {
                    Publication::Broadcast(notification) => {
                        outgoing.send_server_notification(notification).await;
                    }
                    Publication::To(connection, notification) => {
                        outgoing
                            .send_server_notification_to_connections(&[connection], notification)
                            .await;
                    }
                }
            }
        });
        (Self(shared), AbortOnDropHandle::new(publisher))
    }

    pub(crate) fn observer(&self) -> Arc<dyn PromptCacheObserver> {
        self.0.clone()
    }

    /// Publishes observed cache state; thread metadata cannot reconstruct a request lease.
    pub(crate) fn publish_to(&self, connection: ConnectionId, thread_id: ThreadId) {
        let mut registry = self.0.lock();
        let entry = registry.entry(thread_id).or_default();
        self.0.send(Publication::To(
            connection,
            state_notification(thread_id, entry.view()),
        ));
    }
}

impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<ThreadId, Entry>> {
        self.registry
            .lock()
            .expect("prompt-cache registry poisoned")
    }

    fn send(&self, publication: Publication) {
        // The publisher stops only with the server.
        let _ = self.publish.send(publication);
    }

    fn update(&self, thread: ThreadId, change: impl FnOnce(&mut Entry)) {
        let mut registry = self.lock();
        let entry = registry.entry(thread).or_default();
        let before = entry.view();
        change(entry);
        let after = entry.view();
        if after != before {
            self.send(Publication::Broadcast(state_notification(thread, after)));
        }
    }
}

impl PromptCacheObserver for Shared {
    fn epoch(&self, thread: ThreadId) -> u64 {
        self.lock().get(&thread).map_or(0, |entry| entry.epoch)
    }

    fn invalidate(&self, thread: ThreadId) {
        self.update(thread, |entry| {
            entry.epoch += 1;
            entry.lease = None;
        });
    }

    fn completed(&self, thread: ThreadId, request: CompletedRequest) {
        let CompletedRequest {
            epoch,
            started,
            lifetime,
            usage,
        } = request;
        self.update(thread, |entry| {
            if epoch != entry.epoch {
                return;
            }
            if entry
                .lease
                .is_some_and(|(start, ttl)| start.wall() + ttl > started.wall())
                && usage.cached_input_tokens == 0
                && usage.cache_write_input_tokens > 0
            {
                self.send(Publication::Broadcast(
                    ServerNotification::ThreadPromptCacheMissed(
                        ThreadPromptCacheMissedNotification {
                            thread_id: thread.to_string(),
                            rewritten_tokens: usage.cache_write_input_tokens,
                        },
                    ),
                ));
            }
            entry.lease = (usage.cached_input_tokens > 0 || usage.cache_write_input_tokens > 0)
                .then_some((started, lifetime));
        });
    }
}

fn state_notification(thread: ThreadId, estimate: PromptCacheEstimate) -> ServerNotification {
    ServerNotification::ThreadPromptCacheUpdated(ThreadPromptCacheUpdatedNotification {
        thread_id: thread.to_string(),
        estimate,
    })
}

fn unix_seconds(at: SystemTime) -> i64 {
    at.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
        })
}
