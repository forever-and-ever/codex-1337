//! One live callback per registration. A call label can be reused; a
//! registration key names one particular wait, never a conversation item.
use std::collections::HashMap;
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) struct Slot<T, C> {
    pub(super) owner: T,
    pub(super) callback: Option<C>,
}

impl<T, C> Slot<T, C> {
    #[cfg_attr(verus_keep_ghost, verus_spec(out => ensures out == self.callback.is_some()))]
    pub(super) fn unbound(&self) -> bool {
        self.callback.is_some()
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("At most one client callback; binding changes no pending action")]
            out == old(self).callback,
            final(self).callback is None,
            final(self).owner == old(self).owner,
    ))]
    pub(super) fn bind(&mut self) -> Option<C> {
        self.callback.take()
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(ok =>
    requires vstd::std_specs::hash::hash_map_inv(old(slots)),
    ensures
        #![verifier::proof_note("A registration cannot displace a live waiter")]
        vstd::std_specs::hash::hash_map_inv(final(slots)),
        ok == !old(slots)@.contains_key(id),
        final(slots)@ == if ok {
            old(slots)@.insert(id, Slot { owner, callback: Some(callback) })
        } else { old(slots)@ },
))]
pub(super) fn park<T, C>(
    slots: &mut HashMap<u128, Slot<T, C>>,
    id: u128,
    owner: T,
    callback: C,
) -> bool {
    let std::collections::hash_map::Entry::Vacant(entry) = slots.entry(id) else {
        return false;
    };
    entry.insert(Slot {
        owner,
        callback: Some(callback),
    });
    true
}

#[cfg_attr(verus_keep_ghost, verus_spec(out =>
    requires vstd::std_specs::hash::hash_map_inv(old(slots)),
    ensures
        #![verifier::proof_note("Only the exact live request may be consumed; all other requests survive")]
        vstd::std_specs::hash::hash_map_inv(final(slots)),
        final(slots)@ == old(slots)@.remove(id),
        out == match old(slots)@.get(id) {
            Some(slot) => Some(slot.owner),
            None => None,
        },
))]
pub(super) fn claim<T, C>(slots: &mut HashMap<u128, Slot<T, C>>, id: u128) -> Option<T> {
    match slots.remove(&id) {
        Some(slot) => Some(slot.owner),
        None => None,
    }
}
