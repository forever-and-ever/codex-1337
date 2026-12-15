//! A reply belongs to a delivery, not to every client of the process.
//! Replaying an ordinary request admits the new reader. A device challenge
//! is private to its original connection and its original account snapshot.
use std::collections::HashSet;
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) enum Audience<B> {
    Broadcast,
    Addressed(HashSet<u64>),
    Private { owner: u64, binding: B },
}

#[cfg(verus_keep_ghost)]
verus! {
impl<B> Audience<B> {
    pub(super) open spec fn valid(&self) -> bool {
        match self {
            Audience::Addressed(ids) => vstd::std_specs::hash::hash_set_inv(ids),
            _ => true,
        }
    }

    pub(super) open spec fn includes(&self, client: u64) -> bool {
        match self {
            Audience::Broadcast => true,
            Audience::Addressed(ids) => ids@.contains(client),
            Audience::Private{owner,..} => *owner == client,
        }
    }
}
}

impl<B> Audience<B> {
    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            out == match self {
                Audience::Private {binding,..} => Some(binding),
                _ => None,
            },
    ))]
    pub(super) fn binding(&self) -> Option<&B> {
        match self {
            Self::Private { binding, .. } => Some(binding),
            _ => None,
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(ok =>
        requires self.valid(),
        ensures
            #![verifier::proof_note("A reply needs a recipient, plus explicit capability for human-only prompts")]
            ok == (self.includes(client) && (!human_only || enabled)),
    ))]
    pub(super) fn accepts(&self, client: u64, human_only: bool, enabled: bool) -> bool {
        if human_only && !enabled {
            return false;
        }
        match self {
            Self::Broadcast => true,
            Self::Addressed(ids) => ids.contains(&client),
            Self::Private { owner, .. } => *owner == client,
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(send =>
        requires old(self).valid(),
        ensures
            #![verifier::proof_note("Replay adds exactly the new recipient; private requests never replay")]
            final(self).valid(),
            send == !((*old(self)) is Private),
            !send ==> *final(self) == *old(self),
            forall|c:u64| #[trigger] final(self).includes(c) == (old(self).includes(c) || (send && c == client)),
    ))]
    pub(super) fn replay(&mut self, client: u64) -> bool {
        match self {
            Self::Broadcast => true,
            Self::Addressed(ids) => {
                ids.insert(client);
                true
            }
            Self::Private { .. } => false,
        }
    }

    /// A private wait dies with its owner. Ordinary waits survive for a future replay,
    /// even when nobody is left to answer them at the moment.
    #[cfg_attr(verus_keep_ghost, verus_spec(keep =>
        requires old(self).valid(),
        ensures
            #![verifier::proof_note("Disconnect withdraws just one recipient and cancels only that owner's private waits")]
            final(self).valid(),
            keep == !((*old(self)) is Private && old(self).includes(client)),
            (*old(self)) is Private ==> *final(self) == *old(self),
            forall|c:u64| (keep && #[trigger] final(self).includes(c)) ==
                (old(self).includes(c) && (c != client || (*old(self)) is Broadcast)),
    ))]
    pub(super) fn disconnect(&mut self, client: u64) -> bool {
        match self {
            Self::Broadcast => true,
            Self::Addressed(ids) => {
                ids.remove(&client);
                true
            }
            Self::Private { owner, .. } => *owner != client,
        }
    }
}
