//! Runtime custody for automatic unloading, not a claim about every OS descendant.
//! Backend-owned processes through output settlement, executing/yielded Code Mode cells,
//! armed alarms and admitted runtime users pin their exact runtime. Fully detached
//! daemons, connected MCP servers and post-turn MCP jobs or async hooks do not.

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::watch;

pub(crate) enum IdleSeal {
    Sealed,
    Busy,
    Contended,
}

pub(crate) const DEFAULT_THREAD_UNLOAD_DELAY_SECS: u64 = 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeActivity {
    Held {
        count: NonZeroUsize,
        viewers: usize,
        revision: u64,
    },
    Quiet {
        since: Instant,
        revision: u64,
    },
    RewindReserved {
        revision: u64,
        viewers: usize,
    },
    Closing,
}

struct Quiescence {
    revision: u64,
    viewers: usize,
}

impl RuntimeActivity {
    /// Rewind can keep all views. Explicit release can surrender one; a
    /// timer can surrender none. All three require zero non-viewer holds.
    fn quiescent(self) -> Option<Quiescence> {
        match self {
            Self::Quiet { revision, .. } => Some(Quiescence {
                revision,
                viewers: 0,
            }),
            Self::Held {
                count,
                viewers,
                revision,
            } if count.get() == viewers => Some(Quiescence { revision, viewers }),
            _ => None,
        }
    }

    fn next_revision(self) -> u64 {
        let revision = match self {
            Self::Held { revision, .. } | Self::Quiet { revision, .. } => revision,
            Self::RewindReserved { .. } | Self::Closing => {
                unreachable!("sealed runtimes cannot admit work")
            }
        };
        revision
            .checked_add(1)
            .unwrap_or_else(|| unreachable!("runtime activity revision exhausted"))
    }
}

#[derive(Clone, Debug)]
pub struct RuntimeHolds(Arc<watch::Sender<RuntimeActivity>>);

#[derive(Clone, Debug)]
pub struct WeakRuntimeHolds(std::sync::Weak<watch::Sender<RuntimeActivity>>);

impl WeakRuntimeHolds {
    pub fn upgrade(&self) -> Option<RuntimeHolds> {
        self.0.upgrade().map(RuntimeHolds)
    }
}

impl RuntimeHolds {
    pub fn same_runtime(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
    pub fn downgrade(&self) -> WeakRuntimeHolds {
        WeakRuntimeHolds(Arc::downgrade(&self.0))
    }
}

impl Default for RuntimeHolds {
    fn default() -> Self {
        Self(Arc::new(
            watch::channel(RuntimeActivity::Quiet {
                since: Instant::now(),
                revision: 0,
            })
            .0,
        ))
    }
}

/// Dropping a controller is not settlement: the actual work owner retains this guard.
#[derive(Debug)]
pub struct RuntimeHold {
    runtime: RuntimeHolds,
    kind: HoldKind,
}

#[derive(Clone, Copy, Debug)]
enum HoldKind {
    Work,
    Viewer,
}

impl RuntimeHolds {
    pub fn subscribe(&self) -> watch::Receiver<RuntimeActivity> {
        self.0.subscribe()
    }

    pub fn activity(&self) -> RuntimeActivity {
        *self.0.borrow()
    }

    pub fn acquire(&self) -> Option<RuntimeHold> {
        self.acquire_for(HoldKind::Work)
    }

    /// Viewers keep automatic eviction away, not an explicitly guarded rewind.
    pub fn acquire_viewer(&self) -> Option<RuntimeHold> {
        self.acquire_for(HoldKind::Viewer)
    }

    fn acquire_for(&self, kind: HoldKind) -> Option<RuntimeHold> {
        self.0
            .send_if_modified(|state| {
                let (count, viewers) = match *state {
                    RuntimeActivity::Held { count, viewers, .. } => (count.get(), viewers),
                    RuntimeActivity::Quiet { .. } => (0, 0),
                    RuntimeActivity::RewindReserved { .. } | RuntimeActivity::Closing => {
                        return false;
                    }
                };
                let count = count
                    .checked_add(1)
                    .and_then(NonZeroUsize::new)
                    .unwrap_or_else(|| unreachable!("runtime holds exhausted"));
                *state = RuntimeActivity::Held {
                    count,
                    viewers: viewers + usize::from(matches!(kind, HoldKind::Viewer)),
                    revision: state.next_revision(),
                };
                true
            })
            .then(|| RuntimeHold {
                runtime: self.clone(),
                kind,
            })
    }

    pub(crate) fn rewind_revision(&self) -> Option<u64> {
        Some(self.activity().quiescent()?.revision)
    }

    pub(crate) fn close(&self) {
        self.0.send_replace(RuntimeActivity::Closing);
    }

    /// The ticket was issued either while quiet or to the last viewer. Every
    /// acquisition and release changes the revision, even a transient one.
    pub(crate) fn seal(&self, expected_revision: u64) -> bool {
        self.0.send_if_modified(|state| {
            if let Some(idle) = state.quiescent()
                && idle.viewers <= 1
                && idle.revision == expected_revision
            {
                *state = RuntimeActivity::Closing;
                true
            } else {
                false
            }
        })
    }

    pub fn is_closing(&self) -> bool {
        matches!(
            self.activity(),
            RuntimeActivity::RewindReserved { .. } | RuntimeActivity::Closing
        )
    }

    pub(crate) fn reserve_rewind(&self, expected_revision: u64) -> bool {
        self.0.send_if_modified(|state| {
            let Some(Quiescence { revision, viewers }) = state.quiescent() else {
                return false;
            };
            if revision != expected_revision {
                return false;
            }
            *state = RuntimeActivity::RewindReserved { revision, viewers };
            true
        })
    }

    pub(crate) fn release_rewind(&self, expected_revision: u64) -> bool {
        self.0.send_if_modified(|state| {
            let RuntimeActivity::RewindReserved { revision, viewers } = *state else {
                return false;
            };
            if revision != expected_revision {
                return false;
            }
            let revision = expected_revision
                .checked_add(1)
                .unwrap_or_else(|| unreachable!("runtime activity revision exhausted"));
            *state = activity_after_release(viewers, viewers, revision);
            true
        })
    }
}

impl RuntimeHold {
    pub(crate) fn sole_viewer_revision(&self, runtime: &RuntimeHolds) -> Option<u64> {
        if !matches!(self.kind, HoldKind::Viewer) || !runtime.same_runtime(&self.runtime) {
            return None;
        }
        let idle = runtime.activity().quiescent()?;
        (idle.viewers == 1).then_some(idle.revision)
    }

    /// Atomically transfer installation custody to a viewer.
    pub fn into_viewer(mut self) -> Self {
        if matches!(self.kind, HoldKind::Work) {
            self.runtime.0.send_if_modified(|state| {
                match state {
                    RuntimeActivity::Held { viewers, .. } => *viewers += 1,
                    RuntimeActivity::Closing => return false,
                    _ => unreachable!("work held during conversion to a viewer"),
                }
                true
            });
            self.kind = HoldKind::Viewer;
        }
        self
    }
}

impl Drop for RuntimeHold {
    fn drop(&mut self) {
        let viewer = usize::from(matches!(self.kind, HoldKind::Viewer));
        self.runtime.0.send_if_modified(|state| {
            match *state {
                RuntimeActivity::Held { count, viewers, .. } => {
                    *state = activity_after_release(
                        count.get() - 1,
                        viewers - viewer,
                        state.next_revision(),
                    );
                }
                RuntimeActivity::RewindReserved { revision, viewers } if viewer == 1 => {
                    *state = RuntimeActivity::RewindReserved {
                        revision,
                        viewers: viewers - 1,
                    };
                }
                RuntimeActivity::Closing => return false,
                _ => unreachable!("runtime hold lost custody"),
            }
            true
        });
    }
}

fn activity_after_release(count: usize, viewers: usize, revision: u64) -> RuntimeActivity {
    match NonZeroUsize::new(count) {
        Some(count) => RuntimeActivity::Held {
            count,
            viewers,
            revision,
        },
        None => RuntimeActivity::Quiet {
            since: Instant::now(),
            revision,
        },
    }
}
