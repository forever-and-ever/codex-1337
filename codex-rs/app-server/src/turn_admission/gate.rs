//! Admission under one lock. A pending soft upgrade cannot close admission
//! between observing idleness and accounting for a newly admitted start.
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Admissions {
    pub(crate) requests: usize,
    pub(crate) turns: usize,
}

impl Admissions {
    #[cfg_attr(verus_keep_ghost, verus_spec(empty =>
        ensures empty == (self.requests as int + self.turns == 0),
    ))]
    pub(crate) fn is_empty(self) -> bool {
        self.requests == 0 && self.turns == 0
    }
}

#[derive(Debug, Default)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) struct Gate {
    pub(super) closed: bool,
    pub(super) active: Admissions,
}

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) enum Holder {
    Request,
    Turn,
}

#[cfg(verus_keep_ghost)]
verus! {
impl Admissions {
    pub(super) open spec fn count(self, who: Holder) -> int {
        match who { Holder::Request => self.requests as int, Holder::Turn => self.turns as int }
    }
    pub(super) open spec fn other(self, who: Holder) -> int {
        self.requests + self.turns - self.count(who)
    }
}
}

#[derive(Default)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum ShutdownState {
    #[default]
    Running,
    #[cfg(unix)]
    UpgradePending,
    Draining {
        last_logged_running_turn_count: Option<usize>,
    },
    Forced,
}

#[derive(Debug, Eq, PartialEq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum ShutdownAction {
    Noop,
    Finish,
}

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum ShutdownSignal {
    Forceable,
    #[cfg(unix)]
    WhenIdle,
}

// Only acquisition can mint a lease. The RAII guard consumes it on drop.
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) struct Lease(Holder);

#[cfg(verus_keep_ghost)]
verus! {
impl Lease {
    pub(super) closed spec fn holder(&self) -> Holder { self.0 }
}
}

impl Gate {
    #[cfg_attr(verus_keep_ghost, verus_spec(
        ensures
            final(self).active == old(self).active,
            #![verifier::proof_note("A soft signal cannot close admission")]
            final(self).closed == (old(self).closed || signal is Forceable),
            *final(state) == match signal {
                ShutdownSignal::WhenIdle if (*old(state)) is Running => ShutdownState::UpgradePending,
                ShutdownSignal::WhenIdle => *old(state),
                ShutdownSignal::Forceable if (*old(state)) is Draining || (*old(state)) is Forced => ShutdownState::Forced,
                ShutdownSignal::Forceable => ShutdownState::Draining {last_logged_running_turn_count: None},
            },
    ))]
    pub(super) fn signal(&mut self, state: &mut ShutdownState, signal: ShutdownSignal) {
        match signal {
            #[cfg(unix)]
            ShutdownSignal::WhenIdle => {
                if matches!(state, ShutdownState::Running) {
                    *state = ShutdownState::UpgradePending;
                }
            }
            ShutdownSignal::Forceable => {
                self.closed = true;
                *state = match state {
                    ShutdownState::Draining { .. } | ShutdownState::Forced => ShutdownState::Forced,
                    _ => ShutdownState::Draining {
                        last_logged_running_turn_count: None,
                    },
                };
            }
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("Finish only after drain or force")]
            ({
            let idle = old(self).active.requests + old(self).active.turns + running == 0;
            let soft = (*old(state)) is UpgradePending;
            &&& (out is Finish) == ((*old(state)) is Forced || (idle && (soft || (*old(state)) is Draining)))
            &&& final(self).active == old(self).active
            &&& final(self).closed == (old(self).closed || (soft && idle) || (*old(state)) is Draining || (*old(state)) is Forced)
            &&& out is Finish ==> final(self).closed
            &&& *final(state) == if soft && idle {ShutdownState::Draining {last_logged_running_turn_count: None}} else {*old(state)}
        }),
    ))]
    pub(super) fn poll(&mut self, state: &mut ShutdownState, running: usize) -> ShutdownAction {
        match state {
            ShutdownState::Running => ShutdownAction::Noop,
            #[cfg(unix)]
            ShutdownState::UpgradePending => {
                if self.close_if_idle(running) {
                    *state = ShutdownState::Draining {
                        last_logged_running_turn_count: None,
                    };
                    ShutdownAction::Finish
                } else {
                    ShutdownAction::Noop
                }
            }
            ShutdownState::Draining { .. } => {
                self.closed = true;
                if self.active.is_empty() && running == 0 {
                    ShutdownAction::Finish
                } else {
                    ShutdownAction::Noop
                }
            }
            ShutdownState::Forced => {
                self.closed = true;
                ShutdownAction::Finish
            }
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(closed =>
        ensures
            #![verifier::proof_note("Idle requires all three populations to be empty")]
            closed == (old(self).active.requests + old(self).active.turns + running == 0),
            final(self).closed == (old(self).closed || closed),
            final(self).active == old(self).active,
    ))]
    pub(super) fn close_if_idle(&mut self, running: usize) -> bool {
        if !self.active.is_empty() || running != 0 {
            return false;
        }
        self.closed = true;
        true
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("Grant a lease exactly when open and representable")]
            (out is Some) == (!old(self).closed && old(self).active.count(holder) < usize::MAX),
            out is Some ==> out->Some_0.holder() == holder,
            final(self).closed == old(self).closed,
            final(self).active.count(holder) == old(self).active.count(holder) + if out is Some {1int} else {0int},
            final(self).active.other(holder) == old(self).active.other(holder),
    ))]
    pub(super) fn acquire(&mut self, holder: Holder) -> Option<Lease> {
        if self.closed {
            return None;
        }
        let counter = match holder {
            Holder::Request => &mut self.active.requests,
            Holder::Turn => &mut self.active.turns,
        };
        *counter = counter.checked_add(1)?;
        Some(Lease(holder))
    }

    // The outer RAII guard is the sole releaser and cannot be cloned.
    #[cfg_attr(verus_keep_ghost, verus_spec(
        requires old(self).active.count(lease.holder()) > 0,
        ensures
            final(self).closed == old(self).closed,
            #![verifier::proof_note("Consume one permit of the leased kind")]
            final(self).active.count(lease.holder()) + 1 == old(self).active.count(lease.holder()),
            final(self).active.other(lease.holder()) == old(self).active.other(lease.holder()),
    ))]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "a permit must not be redeemable twice"
    )]
    pub(super) fn release(&mut self, lease: Lease) {
        match lease.0 {
            Holder::Request => self.active.requests -= 1,
            Holder::Turn => self.active.turns -= 1,
        }
    }
}
