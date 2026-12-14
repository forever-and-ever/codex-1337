//! Walk the inbox in commit order. The actor can accept a successor while
//! busy, but cannot be bypassed by directly enqueueing an abandoned row.

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) enum MailProjection {
    Submitting,
    Projecting,
    Published,
    Admitting,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) enum Prefix {
    Ready,
    Busy,
    Blocked,
}

impl Prefix {
    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("Replay exactly the unowned rows before the first unfinished projection")]
            out == (*old(self) is Ready && owner is None),
            (*final(self) is Ready) == (*old(self) is Ready &&
                (owner is None || *(owner->Some_0) is Published)),
            (*final(self) is Blocked) == (*old(self) is Blocked ||
                (!(*old(self) is Ready) && owner is None)),
    ))]
    pub(super) fn replay(&mut self, owner: Option<&MailProjection>) -> bool {
        match owner {
            Some(MailProjection::Published) => false,
            Some(_) => {
                if matches!(self, Self::Ready) {
                    *self = Self::Busy;
                }
                false
            }
            None if matches!(self, Self::Ready) => true,
            None => {
                *self = Self::Blocked;
                false
            }
        }
    }
}
