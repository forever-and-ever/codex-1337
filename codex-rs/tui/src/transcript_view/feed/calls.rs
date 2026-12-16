//! The feed distinguishes no calls, one identity and more than one.
//! Separate cells, steps and header scopes can overlap. Adding counts
//! would count a call twice when its source and result arrive apart.
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(not(verus_keep_ghost), derive(Clone, Copy, PartialEq, Eq))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) enum Calls {
    None,
    One { id: usize, code: bool },
    Many,
}

#[cfg(verus_keep_ghost)]
verus! {
// Is this scope contained in the singleton {id}? Together these queries
// distinguish every class, including the empty scope.
pub(super) open spec fn within(c: Calls, id: usize) -> bool {
    match c {
        Calls::None => true,
        Calls::One { id: key, .. } => key == id,
        Calls::Many => false,
    }
}

pub(super) open spec fn has_code(c: Calls) -> bool {
    match c {
        Calls::One { code, .. } => code,
        _ => false,
    }
}
}

impl Calls {
    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("Regrouping invocation evidence preserves every singleton test")]
            forall|id: usize| #[trigger] within(out, id) == (within(self, id) && within(other, id)),
            (out is None) == (self is None && other is None),
            out is One ==> has_code(out) == (has_code(self) || has_code(other)),
    ))]
    pub(super) fn merge(self, other: Self) -> Self {
        match (self, other) {
            (Self::None, calls) | (calls, Self::None) => calls,
            (
                Self::One { id, code },
                Self::One {
                    id: rhs,
                    code: also,
                },
            ) if id == rhs => Self::One {
                id,
                code: code || also,
            },
            _ => Self::Many,
        }
    }
}
