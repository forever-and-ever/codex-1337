//! A queue edit is a deletion receipt plus optional text, never a new send.
use std::collections::HashMap;
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) struct Removal {
    pub(super) request: u128,
    pub(super) item: String,
    pub(super) edit: Option<String>,
}

impl Removal {
    #[cfg_attr(verus_keep_ghost, verus_spec(text =>
        ensures
            #![verifier::proof_note("Restore an edit on deletion or missing receipt, never after dispatch won")]
            text == if deleted == Some(false) { None } else { self.edit },
    ))]
    pub(super) fn recover(self, deleted: Option<bool>) -> Option<String> {
        match deleted {
            Some(false) => None,
            _ => self.edit,
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(ok =>
    requires vstd::std_specs::hash::hash_map_inv(old(pending)),
    ensures
        #![verifier::proof_note("At most one outstanding queue removal per thread")]
        vstd::std_specs::hash::hash_map_inv(final(pending)),
        ok == !old(pending)@.contains_key(thread),
        final(pending)@ == if ok { old(pending)@.insert(thread, removal) } else { old(pending)@ },
))]
pub(super) fn begin(pending: &mut HashMap<u128, Removal>, thread: u128, removal: Removal) -> bool {
    let std::collections::hash_map::Entry::Vacant(slot) = pending.entry(thread) else {
        return false;
    };
    slot.insert(removal);
    true
}

#[cfg_attr(verus_keep_ghost, verus_spec(removal =>
    requires vstd::std_specs::hash::hash_map_inv(old(pending)),
    ensures
        #![verifier::proof_note("Only the exact receipt can consume a queue edit, once")]
        vstd::std_specs::hash::hash_map_inv(final(pending)),
        removal == match old(pending)@.get(thread) {
            Some(r) if r.request == request => Some(r),
            _ => None,
        },
        final(pending)@ == if removal is Some { old(pending)@.remove(thread) } else { old(pending)@ },
))]
pub(super) fn claim(
    pending: &mut HashMap<u128, Removal>,
    thread: u128,
    request: u128,
) -> Option<Removal> {
    let current = pending.get(&thread)?;
    if current.request != request {
        return None;
    }
    pending.remove(&thread)
}
