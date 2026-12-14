//! The phase owns the actual one-shot cleanup, not a prediction of its state.
use codex_history::QueuedInputReceipt;
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) enum Custody<T> {
    Awaiting(T),
    Recording(T),
    Accepted(T, QueuedInputReceipt),
    Closed,
}

impl<T> Custody<T> {
    #[cfg_attr(verus_keep_ghost, verus_spec(
        ensures
            #![verifier::proof_note("Recording keeps the original cleanup")]
            *final(self) == match *old(self) {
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

    // An unclaimed receipt still belongs to the canonical index, never to this cleanup.
    #[cfg_attr(verus_keep_ghost, verus_spec(unclaimed =>
        ensures
            #![verifier::proof_note("A receipt belongs to one recording owner or returns unclaimed")]
            ({
            let matched = (*old(self)) is Recording && expected@ == receipt.id@ && turn@ == receipt.turn_id@;
            &&& unclaimed == if matched {None} else {Some(receipt)}
            &&& *final(self) == match *old(self) {
                Custody::Recording(t) if matched => Custody::Accepted(t, receipt),
                other => other,
            }
        }),
    ))]
    pub(super) fn accept(
        &mut self,
        expected: &str,
        turn: &str,
        receipt: QueuedInputReceipt,
    ) -> Option<QueuedInputReceipt> {
        if expected != receipt.id.as_str() || turn != receipt.turn_id.as_str() {
            return Some(receipt);
        }
        match self.take() {
            Self::Recording(t) => {
                *self = Self::Accepted(t, receipt);
                None
            }
            other => {
                *self = other;
                Some(receipt)
            }
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("Release the cleanup with its accepted receipt")]
            out == match *old(self) { Custody::Accepted(t,r) => Some((t,r)), _ => None },
            *final(self) == if out is Some {Custody::Closed} else {*old(self)},
    ))]
    pub(super) fn release(&mut self) -> Option<(T, QueuedInputReceipt)> {
        match self.take() {
            Self::Accepted(t, r) => Some((t, r)),
            other => {
                *self = other;
                None
            }
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("Only a pending admission can be vetoed")]
            out == match *old(self) { Custody::Awaiting(t) => Some(t), _ => None },
            (*final(self)) is Closed,
    ))]
    pub(super) fn veto(&mut self) -> Option<T> {
        match self.take() {
            Self::Awaiting(t) => Some(t),
            _ => None,
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(previous =>
        ensures
            #![verifier::proof_note("Withdraw the previous owner")]
            previous == *old(self), (*final(self)) is Closed,
    ))]
    pub(super) fn take(&mut self) -> Self {
        let mut previous = Self::Closed;
        std::mem::swap(&mut previous, self);
        previous
    }
}
