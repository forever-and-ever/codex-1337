//! Ordered source boundaries stay ordered after a text replacement.
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

// Zero stays at the start. A nonempty prefix owns the header; the first
// boundary past the retained head also owns the entire replacement marker.
#[cfg(verus_keep_ghost)]
verus! {
pub(super) open spec fn mapped(head:int, tail:int, marker:int, header:int, boundary:int) -> int {
    if boundary == 0 { 0 }
    else if boundary <= head { header + boundary }
    else if boundary <= tail { header + head + marker }
    else { header + head + marker + (boundary - tail) }
}
}

#[cfg_attr(verus_keep_ghost, verus_spec(y =>
    requires
        removed.start <= removed.end,
        header + removed.start + marker + (if boundary > removed.end {boundary-removed.end} else {0int}) <= usize::MAX,
    ensures
        #![verifier::proof_note("Map every boundary through the same replacement")]
        y == mapped(removed.start as int,removed.end as int,marker as int,header as int,boundary as int),
        forall|z:int| 0 <= z <= boundary ==>
            #[trigger] mapped(removed.start as int,removed.end as int,marker as int,header as int,z) <= y,
))]
pub(super) fn project(
    removed: &std::ops::Range<usize>,
    marker: usize,
    header: usize,
    boundary: usize,
) -> usize {
    let head = removed.start;
    let tail = removed.end;
    if boundary == 0 {
        0
    } else if boundary <= head {
        header + boundary
    } else {
        header + head + marker + boundary.saturating_sub(tail)
    }
}
