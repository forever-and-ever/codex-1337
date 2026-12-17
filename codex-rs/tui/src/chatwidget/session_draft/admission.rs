//! A lookup is not authority to send. Only Enter can supply that authority;
//! only the matching receipt can spend it.
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(not(verus_keep_ghost), derive(Clone, Copy, Debug, PartialEq, Eq))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Phase<P> {
    Editing,
    Resolving(u128),
    SubmitWhenReady(u128),
    Unavailable,
    Starting,
    AwaitingSignIn(P),
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) enum Action {
    Start,
    Wait,
    Recover,
}

impl<P> Phase<P> {
    #[cfg_attr(verus_keep_ghost, verus_spec(accepted =>
        ensures
            #![verifier::proof_note("Lookup cannot retarget a committed submission")]
            accepted == !((*old(self)) is Starting || (*old(self)) is SubmitWhenReady),
            *final(self) == if accepted { Phase::Resolving(id) } else { *old(self) },
    ))]
    pub(super) fn begin(&mut self, id: u128) -> bool {
        match self {
            Self::Starting | Self::SubmitWhenReady(_) => false,
            _ => {
                *self = Self::Resolving(id);
                true
            }
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(action =>
        ensures
            #![verifier::proof_note("Enter starts once or waits for precisely the current choice")]
            (action is Start) == ((*old(self)) is Editing),
            (action is Recover) == ((*old(self)) is Unavailable || (*old(self)) is AwaitingSignIn),
            *final(self) == match *old(self) {
                Phase::Editing => Phase::Starting,
                Phase::Resolving(id) => Phase::SubmitWhenReady(id),
                other => other,
            },
    ))]
    pub(super) fn submit(&mut self) -> Action {
        match self {
            Self::Editing => {
                *self = Self::Starting;
                Action::Start
            }
            Self::Resolving(id) => {
                *self = Self::SubmitWhenReady(*id);
                Action::Wait
            }
            Self::Unavailable | Self::AwaitingSignIn(_) => Action::Recover,
            Self::SubmitWhenReady(_) | Self::Starting => Action::Wait,
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(reply =>
        ensures
            #![verifier::proof_note("Only the current receipt may install settings or honor Enter")]
            (reply == Some(true)) == (*self == Phase::SubmitWhenReady(id)),
            (reply == Some(false)) == (*self == Phase::Resolving(id)),
    ))]
    pub(crate) fn lookup(&self, id: u128) -> Option<bool> {
        match self {
            Self::Resolving(current) if id == *current => Some(false),
            Self::SubmitWhenReady(current) if id == *current => Some(true),
            _ => None,
        }
    }
}
