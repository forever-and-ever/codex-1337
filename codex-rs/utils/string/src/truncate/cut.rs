//! Round both retained slices inward to UTF-8 boundaries after selecting
//! the byte interval. Only hard-cap callers charge the marker.
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) enum Cut {
    Whole,
    Prefix,
    Middle { start: usize, end: usize },
}

#[cfg_attr(verus_keep_ghost, verus_spec(out =>
    ensures
        #![verifier::proof_note("Retain the whole payload whenever it fits")]
        (out is Whole) == (len <= budget),
        (out is Prefix) == (len > budget && marker > budget),
        match out {
            Cut::Middle { start:a, end:b } => {
                &&& a < b <= len
                &&& a + (len - b) + marker == budget
                &&& a <= len - b <= a + 1
            },
            _ => true,
        },
))]
pub(super) fn plan(len: usize, budget: usize, marker: usize) -> Cut {
    if len <= budget {
        return Cut::Whole;
    }
    let Some(payload) = budget.checked_sub(marker) else {
        return Cut::Prefix;
    };
    let start = payload / 2;
    Cut::Middle {
        start,
        end: len - (payload - start),
    }
}
