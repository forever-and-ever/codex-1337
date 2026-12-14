//! One owner for the proposed or retained checkpoint. A worker proposing an
//! update stays live during the probe. A retry moves the same retained value.
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) enum Handoff<T, P, D> {
    Idle,
    Checking(P, T),
    Replacing(D, T),
    Failed(T),
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) enum Retry<P, D> {
    Probe(P),
    Previous(D),
}

impl<T, P, D> Handoff<T, P, D> {
    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("A probe cannot expose the checkpoint")]
            out == match *self {
            Handoff::Replacing(_,t) | Handoff::Failed(t) => Some(&t),
            _ => None,
        },
    ))]
    pub(super) fn checkpoint(&self) -> Option<&T> {
        match self {
            Self::Replacing(_, t) | Self::Failed(t) => Some(t),
            _ => None,
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("Return the current probe when replacing the worker")]
            out == match *old(self) { Handoff::Checking(p,_) => Some(p), _ => None },
            *final(self) == match *old(self) {
                Handoff::Checking(_,t) => Handoff::Replacing(attempt,t),
                other => other,
            },
    ))]
    pub(super) fn admit(&mut self, attempt: D) -> Option<P> {
        let mut old = Self::Idle;
        std::mem::swap(self, &mut old);
        match old {
            Self::Checking(probe, t) => {
                *self = Self::Replacing(attempt, t);
                Some(probe)
            }
            other => {
                *self = other;
                None
            }
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("Only a live probe can be rejected")]
            out == match *old(self) { Handoff::Checking(p,_) => Some(p), _ => None },
            *final(self) == match *old(self) {
                Handoff::Checking(_,t) => if recovery { Handoff::Failed(t) } else { Handoff::Idle },
                other => other,
            },
    ))]
    pub(super) fn reject(&mut self, recovery: bool) -> Option<P> {
        let mut old = Self::Idle;
        std::mem::swap(self, &mut old);
        match old {
            Self::Checking(probe, t) => {
                if recovery {
                    *self = Self::Failed(t);
                }
                Some(probe)
            }
            other => {
                *self = other;
                None
            }
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(
        ensures
            #![verifier::proof_note("Failure retains the checkpoint")]
            *final(self) == match *old(self) {
            Handoff::Failed(t) | Handoff::Checking(_,t) | Handoff::Replacing(_,t) => Handoff::Failed(t),
            Handoff::Idle => Handoff::Failed(empty),
        },
    ))]
    pub(super) fn fail(&mut self, empty: T) {
        let mut old = Self::Idle;
        std::mem::swap(self, &mut old);
        *self = Self::Failed(match old {
            Self::Idle => empty,
            Self::Failed(t) | Self::Checking(_, t) | Self::Replacing(_, t) => t,
        });
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(ok =>
        ensures
            #![verifier::proof_note("Retry only a failed handoff")]
            ok == ((*old(self)) is Failed),
            *final(self) == match *old(self) {
                Handoff::Failed(t) => match action {
                    Retry::Probe(probe) => Handoff::Checking(probe,t),
                    Retry::Previous(attempt) => Handoff::Replacing(attempt,t),
                },
                other => other,
            },
    ))]
    pub(super) fn retry(&mut self, action: Retry<P, D>) -> bool {
        let mut old = Self::Idle;
        std::mem::swap(self, &mut old);
        match old {
            Self::Failed(t) => {
                *self = match action {
                    Retry::Probe(probe) => Self::Checking(probe, t),
                    Retry::Previous(attempt) => Self::Replacing(attempt, t),
                };
                true
            }
            other => {
                *self = other;
                false
            }
        }
    }

    // Ready accepts the initial launch too. Duplicate Ready during a probe
    // cannot drop the proposal or strand the reload caller.
    #[cfg_attr(verus_keep_ghost, verus_spec(ok =>
        ensures
            #![verifier::proof_note("Only the current worker may take over")]
            ok == (sender == current && ((*old(self)) is Idle || (*old(self)) is Replacing)),
            *final(self) == if ok { Handoff::Idle } else { *old(self) },
    ))]
    pub(super) fn ready(&mut self, current: u64, sender: u64) -> bool {
        if current != sender || !matches!(self, Self::Idle | Self::Replacing(..)) {
            return false;
        }
        *self = Self::Idle;
        true
    }
}
