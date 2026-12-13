//! The phase owns the actual one-shot cleanup, not a prediction of its state.
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) enum Custody<T> {
    Awaiting(T),
    Recording(T),
    Accepted(T),
    Closed,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) enum Evidence {
    Checkpoint,
    Veto,
}

impl<T> Custody<T> {
    #[cfg_attr(verus_keep_ghost, verus_spec(
        ensures *final(self) == match *old(self) {
            Custody::Awaiting(token) => Custody::Recording(token),
            other => other,
        },
    ))]
    pub(super) fn begin(&mut self) {
        *self = match self.take() {
            Self::Awaiting(t) => Self::Recording(t),
            other => other,
        };
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(ok =>
        ensures
            ok == ((*old(self)) is Recording && expected@ == id@ && turn@ == owner@),
            *final(self) == match *old(self) {
                 Custody::Recording(t) if ok => Custody::Accepted(t),
                 other => other,
            },
    ))]
    pub(super) fn accept(&mut self, expected: &str, turn: &str, id: &str, owner: &str) -> bool {
        if expected != id || turn != owner || !matches!(self, Self::Recording(_)) {
            return false;
        }
        if let Self::Recording(token) = self.take() {
            *self = Self::Accepted(token);
        }
        true
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            out == match (*old(self),evidence) {
                (Custody::Accepted(t),Evidence::Checkpoint) | (Custody::Awaiting(t),Evidence::Veto) => Some(t),
                _ => None,
            },
            *final(self) == if out is Some || evidence is Veto { Custody::Closed } else { *old(self) },
    ))]
    pub(super) fn release(&mut self, evidence: Evidence) -> Option<T> {
        if matches!(evidence, Evidence::Checkpoint) && !matches!(self, Self::Accepted(_)) {
            return None;
        }
        match (self.take(), evidence) {
            (Self::Accepted(t), Evidence::Checkpoint) | (Self::Awaiting(t), Evidence::Veto) => {
                Some(t)
            }
            _ => None,
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(previous =>
        ensures previous == *old(self), (*final(self)) is Closed,
    ))]
    pub(super) fn take(&mut self) -> Self {
        let mut previous = Self::Closed;
        std::mem::swap(&mut previous, self);
        previous
    }
}
