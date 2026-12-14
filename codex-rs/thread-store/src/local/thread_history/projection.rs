//! Keep source ordinals until the two indexed reads have been interleaved.
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {
pub(super) open spec fn ordered<T>(items: Seq<(i64,T)>) -> bool {
    forall|i:int,j:int| #![auto] 0 <= i < j < items.len() ==> items[i].0 <= items[j].0
}
}

#[cfg_attr(verus_keep_ghost, verus_spec(
    requires ordered(old(items)@),
    ensures
        ordered(final(items)@),
        #![verifier::proof_note("Insert the answer without reordering source rows")]
        exists|i:int| 0 <= i <= old(items).len() &&
            final(items)@ == #[trigger] old(items)@.insert(i,answer),
))]
pub(super) fn include_answer<T>(items: &mut Vec<(i64, T)>, answer: (i64, T)) {
    // Usually already last. Move only the suffix following the answer.
    let mut i = items.len();
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            ordered(items@), items@ == old(items)@, i <= items.len(),
            forall|k:int| #![auto] i <= k < items.len() ==> items@[k].0 > answer.0,
        decreases i,
    ))]
    while i != 0 && items[i - 1].0 > answer.0 {
        i -= 1;
    }
    items.insert(i, answer);
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(items@ == old(items)@.insert(i as int,answer));
        assert forall|j:int,k:int| #![auto] 0 <= j < k < items.len() implies items@[j].0 <= items@[k].0 by {
            if j < i && k == i {
                assert(old(items)@[j].0 <= old(items)@[i-1].0);
            }
        }
    }
}

/// Rows arrive in traversal order, including the lookahead. Neither cursor
/// may point at the lookahead: the next query excludes its anchor.
#[cfg_attr(verus_keep_ghost, verus_spec(edges =>
    requires size > 0,
    ensures
        #![verifier::proof_note("Derive boundaries from the returned rows")]
        ({
        let n = if old(rows).len() > size { size } else { old(rows).len() };
        &&& final(rows)@ == old(rows)@.take(n as int)
        &&& edges.0 == if n == 0 {None} else {Some(&old(rows)@[0])}
        &&& edges.1 == if old(rows).len() > size {Some(&old(rows)@[n-1])} else {None}
    }),
))]
pub(super) fn window<T>(rows: &mut Vec<T>, size: usize) -> (Option<&T>, Option<&T>) {
    let more = rows.len() > size;
    rows.truncate(size);
    (rows.first(), if more { rows.last() } else { None })
}
