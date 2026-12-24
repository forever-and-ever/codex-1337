//! A position belongs to one observation; a permit to one reviewed target.
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_spec(out =>
    ensures
        #![verifier::proof_note("A foreign, zero or past-end address never aliases retained evidence")]
        (out is Some) == (page == requested && 0 < ordinal <= len),
        out is Some ==> out->Some_0 < len && out->Some_0 + 1 == ordinal,
))]
pub fn resolve(page: u64, requested: u64, ordinal: usize, len: usize) -> Option<usize> {
    if page == requested && ordinal > 0 && ordinal <= len {
        Some(ordinal - 1)
    } else {
        None
    }
}

/// The caller budgets framing separately and subdivides oversize blocks before selection.
#[cfg_attr(verus_keep_ghost, verus_spec(out =>
    ensures
        #![verifier::proof_note("A fitting block advances the cursor and spends exactly its cost")]
        (out is Some) == (cursor < len && cost <= remaining),
        out is Some ==> {
            let (next, rest) = out->Some_0;
            &&& next == cursor + 1
            &&& next <= len
            &&& len - next < len - cursor
            &&& rest + cost == remaining
        },
))]
pub fn advance(cursor: usize, len: usize, remaining: usize, cost: usize) -> Option<(usize, usize)> {
    if cursor < len && cost <= remaining {
        Some((cursor + 1, remaining - cost))
    } else {
        None
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub struct Permit<T>(T);

#[cfg(verus_keep_ghost)]
verus! {
impl<T> Permit<T> {
    pub closed spec fn operand(&self) -> T { self.0 }
}
}

/// The private response channel binds the choice to this proposal, not to a reusable ID.
#[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("An unselected or cancelled target cannot be dispatched")]
            (out is Some) == (selected && connected),
            out is Some ==> out->Some_0.operand() == target,
    ))]
pub fn issue<T>(target: T, selected: bool, connected: bool) -> Option<Permit<T>> {
    if selected && connected {
        Some(Permit(target))
    } else {
        None
    }
}

impl<T> Permit<T> {
    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("One linear permit releases only its reviewed operand")]
            out == self.operand(),
    ))]
    pub fn redeem(self) -> T {
        self.0
    }
}
