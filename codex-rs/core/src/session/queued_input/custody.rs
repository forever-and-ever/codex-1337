//! The receipt and cleanup stay together from reservation through publication.
use codex_history::QueueDisposition;
use codex_history::QueueReceipts;
use codex_history::QueuedInputReceipt;
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) enum Custody<T> {
    Awaiting(T),
    Writing(T, QueuedInputReceipt, QueueDisposition),
    Recorded(T, QueuedInputReceipt, QueueDisposition),
    Closed,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) enum Recovery {
    Skip,
    InspectHistory,
    Continue,
}

#[cfg(verus_keep_ghost)]
verus! {
impl<T> Custody<T> {
    pub(super) open spec fn owner(self) -> Option<T> {
        match self {
            Custody::Awaiting(t) | Custody::Writing(t,_,_) | Custody::Recorded(t,_,_) => Some(t),
            Custody::Closed => None,
        }
    }
}
}

impl<T> Custody<T> {
    #[cfg_attr(verus_keep_ghost, verus_spec(ok =>
        ensures
            #![verifier::proof_note("Reserve the pending owner only for its own row and turn")]
            ok == ((*old(self)) is Awaiting && expected@ == receipt.id@ && turn@ == receipt.turn_id@),
            final(self).owner() == old(self).owner(),
            *final(self) == match *old(self) {
                Custody::Awaiting(t) if ok => Custody::Writing(t, receipt, purpose),
                other => other,
            },
    ))]
    pub(super) fn begin(
        &mut self,
        expected: &str,
        turn: &str,
        receipt: QueuedInputReceipt,
        purpose: QueueDisposition,
    ) -> bool {
        if expected != receipt.id.as_str() || turn != receipt.turn_id.as_str() {
            return false;
        }
        match self.take() {
            Self::Awaiting(t) => {
                *self = Self::Writing(t, receipt, purpose);
                true
            }
            other => {
                *self = other;
                false
            }
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(ok =>
        ensures
            #![verifier::proof_note("Flush preserves the exact owner, receipt and disposition")]
            *final(self) == match *old(self) {
                Custody::Writing(t,r,p) => Custody::Recorded(t,r,p),
                other => other,
            },
            ok == ((*old(self)) is Writing),
            final(self).owner() == old(self).owner(),
    ))]
    pub(super) fn confirm(&mut self) -> bool {
        match self.take() {
            Self::Writing(t, r, p) => {
                *self = Self::Recorded(t, r, p);
                true
            }
            other => {
                *self = other;
                false
            }
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        requires old(index).valid(),
        ensures
            final(index).valid(),
            #![verifier::proof_note("Publication releases exactly the recorded owner and only after agreement")]
            match *old(self) {
                Custody::Recorded(t,r,d) => {
                    &&& (*final(self)) is Closed
                    &&& final(index).entries() == if old(index).contains(r.id@) {
                        old(index).entries()
                    } else {
                        old(index).entries().insert(r.id@, (r.turn_id, d))
                    }
                    &&& if old(index).agrees(r,d) {
                        &&& out == Ok(Some(t))
                        &&& final(index).contains(r.id@)
                        &&& final(index).agrees(r,d)
                    } else {
                        &&& out is Err
                        &&& final(index).entries() == old(index).entries()
                    }
                },
                _ => out == Ok(None) && *final(self) == *old(self)
                    && final(index).entries() == old(index).entries(),
            },
            out is Ok && out->Ok_0 is Some ==>
                old(self).owner() == out->Ok_0 && final(self).owner() is None,
    ))]
    pub(super) fn release(&mut self, index: &mut QueueReceipts) -> Result<Option<T>, ()> {
        match self.take() {
            Self::Recorded(t, r, d) => {
                if index.record(r, d) {
                    Ok(Some(t))
                } else {
                    Err(())
                }
            }
            other => {
                *self = other;
                Ok(None)
            }
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("A veto is never a prompt to resume")]
            out == match *self {
                Custody::Writing(_,_,QueueDisposition::Input) => Recovery::InspectHistory,
                Custody::Recorded(_,_,QueueDisposition::Input) => Recovery::Continue,
                _ => Recovery::Skip,
            },
    ))]
    pub(super) fn recovery(&self) -> Recovery {
        match self {
            Self::Writing(_, _, QueueDisposition::Input) => Recovery::InspectHistory,
            Self::Recorded(_, _, QueueDisposition::Input) => Recovery::Continue,
            _ => Recovery::Skip,
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(
        ensures
            #![verifier::proof_note("Cancellation cannot retire a committed owner")]
            *final(self) == match *old(self) {
                Custody::Recorded(..) => *old(self),
                _ => Custody::Closed,
            },
    ))]
    pub(super) fn withdraw(&mut self) {
        if !matches!(self, Self::Recorded(..)) {
            *self = Self::Closed;
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(previous =>
        ensures
            #![verifier::proof_note("Withdrawal leaves no remaining owner")]
            previous == *old(self), final(self).owner() is None, (*final(self)) is Closed,
    ))]
    fn take(&mut self) -> Self {
        let mut previous = Self::Closed;
        std::mem::swap(&mut previous, self);
        previous
    }
}
