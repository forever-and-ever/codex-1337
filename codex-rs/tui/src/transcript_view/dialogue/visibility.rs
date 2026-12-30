//! The nearest boundary or answer to the right decides the fate of speech.
//! Work is the identity, even across a page seam.
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(not(verus_keep_ghost), derive(Clone, Copy, PartialEq, Eq))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Mark {
    Work,
    Boundary,
    Answer,
    Speech,
    Receipt,
}

#[cfg(verus_keep_ghost)]
verus! {
pub(crate) open spec fn closed(s: Seq<Mark>, i: int, suffix: bool) -> bool
    decreases s.len() - i
{
    if i >= s.len() { suffix }
    else if s[i] is Answer { true }
    else if s[i] is Boundary { false }
    else { closed(s, i + 1, suffix) }
}

pub(crate) open spec fn visible(s: Seq<Mark>, i: int, suffix: bool) -> bool {
    s[i] is Receipt || s[i] is Boundary || s[i] is Answer ||
        (s[i] is Speech && !closed(s, i + 1, suffix))
}

// A suffix has just one observable effect on all earlier speech. Passing
// the effect rather than the suffix is exact at every cut, including an
// empty page or a cut inside an interrupted turn.
proof fn seam(left: Seq<Mark>, right: Seq<Mark>, i: int, suffix: bool)
    requires 0 <= i <= left.len(),
    ensures
        closed(left + right, i, suffix) == closed(left, i, closed(right, 0, suffix)),
        i < left.len() ==> visible(left + right, i, suffix) == visible(left, i, closed(right, 0, suffix)),
    decreases left.len() - i,
{
    if i == left.len() {
        shift(left, right, 0, suffix);
    } else {
        assert((left + right)[i] == left[i]);
        seam(left, right, i + 1, suffix);
    }
}

proof fn shift(left: Seq<Mark>, right: Seq<Mark>, i: int, suffix: bool)
    requires 0 <= i <= right.len(),
    ensures
        closed(left + right, left.len() + i, suffix) == closed(right, i, suffix),
        i < right.len() ==> visible(left + right, left.len() + i, suffix) == visible(right, i, suffix),
    decreases right.len() - i,
{
    if i < right.len() {
        assert((left + right)[left.len() + i] == right[i]);
        shift(left, right, i + 1, suffix);
    }
}
}

#[cfg_attr(verus_keep_ghost, verus_spec(out =>
    ensures
        #![verifier::proof_note("Each page returns the exact context needed by its older neighbour")]
        out == closed(old(page)@, 0, suffix),
        final(page).len() == old(page).len(),
        #![verifier::proof_note("Preserve receipts without changing the surrounding answer boundary")]
        forall|k:int| 0 <= k < old(page).len() ==>
            (!(#[trigger] final(page)@[k] is Work) == visible(old(page)@, k, suffix)),
))]
pub(crate) fn project(page: &mut [Mark], suffix: bool) -> bool {
    let mut answered = suffix;
    let mut i = page.len();
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            i <= page.len(), page.len() == old(page).len(),
            answered == closed(old(page)@, i as int, suffix),
            forall|k:int| 0 <= k < i ==> #[trigger] page@[k] == old(page)@[k],
            forall|k:int| i <= k < page.len() ==>
                (!(#[trigger] page@[k] is Work) == visible(old(page)@, k, suffix)),
        decreases i,
    ))]
    while i > 0 {
        i -= 1;
        match page[i] {
            Mark::Boundary => answered = false,
            Mark::Answer => answered = true,
            Mark::Speech => {
                if answered {
                    page[i] = Mark::Work;
                }
            }
            Mark::Work | Mark::Receipt => {}
        }
    }
    answered
}
