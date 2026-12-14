//! Half-open intervals in nanoseconds relative to the requested window.
//! Walk backwards so the unclassified time is always one prefix.
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) struct Slice {
    pub(super) earlier: u128,
    pub(super) work: u128,
    pub(super) gap: u128,
}

#[cfg_attr(verus_keep_ghost, verus_spec(s =>
    requires left <= right,
    ensures
        #![verifier::proof_note("Account for the entire remaining window")]
        s.earlier + s.work + s.gap == end,
        s.earlier == if left < end {left} else {end},
        s.earlier + s.work == if right < end {right} else {end},
))]
pub(super) fn split(end: u128, left: u128, right: u128) -> Slice {
    let earlier = left.min(end);
    let stop = right.min(end);
    Slice {
        earlier,
        work: stop - earlier,
        gap: end - stop,
    }
}

#[cfg(verus_keep_ghost)]
verus! {
// Pairs are (end, start), sorted by end. Count individual missing instants
// independently of the algorithm, including contained and overlapping retries.
pub(super) open spec fn ordered(xs: Seq<(u128,u128)>) -> bool {
    &&& forall|i:int| 0 <= i < xs.len() ==> #[trigger] xs[i].1 <= xs[i].0
    &&& forall|i:int,j:int| 0 <= i < j < xs.len() ==> #[trigger] xs[i].0 <= #[trigger] xs[j].0
}
pub(super) open spec fn missing(xs: Seq<(u128,u128)>, n:int, t:int) -> bool {
    forall|i:int| 0 <= i < n ==> !(#[trigger] xs[i].1 <= t < xs[i].0)
}
pub(super) open spec fn count(xs: Seq<(u128,u128)>, n:int, end:int) -> int
    decreases end
{
    if end <= 0 {0} else {
        count(xs,n,end-1) + if missing(xs,n,end-1) {1int} else {0int}
    }
}
proof fn empty(xs: Seq<(u128,u128)>, end:int)
    requires end >= 0
    ensures count(xs,0,end) == end
    decreases end
{
    if end > 0 {empty(xs,end-1);}
}
proof fn peel(xs: Seq<(u128,u128)>, n:int, end:int)
    requires ordered(xs), 0 < n <= xs.len(), end >= 0
    ensures ({
        let (r,l) = xs[n-1];
        count(xs,n,end) == count(xs,n-1, if end<l {end} else {l as int})
            + if end>r {end-r} else {0int}
    })
    decreases end
{
    let (r,l) = xs[n-1];
    if end > 0 {
        peel(xs,n,end-1);
        if end <= l {
            assert(missing(xs,n,end-1) == missing(xs,n-1,end-1));
        } else if end <= r {
            assert(!missing(xs,n,end-1));
        } else {
            assert forall|i:int| 0 <= i < n implies #[trigger] xs[i].0 <= r by {}
        }
    }
}
}

#[cfg_attr(verus_keep_ghost, verus_spec(out =>
    requires ordered(xs@),
    ensures
        #![verifier::proof_note("Count each uncovered instant once")]
        out == count(xs@,xs.len() as int,window as int), out <= window,
))]
pub(super) fn gaps(xs: &[(u128, u128)], window: u128) -> u128 {
    let mut end = window;
    let mut gap = 0;
    let mut n = xs.len();
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant ordered(xs@), n <= xs.len(), end + gap <= window,
            gap + count(xs@,n as int,end as int) == count(xs@,xs.len() as int,window as int),
        decreases n,
    ))]
    while n > 0 {
        #[cfg(verus_keep_ghost)]
        proof! { peel(xs@,n as int,end as int); }
        n -= 1;
        let (right, left) = xs[n];
        let part = split(end, left, right);
        gap += part.gap;
        end = part.earlier;
    }
    #[cfg(verus_keep_ghost)]
    proof! {empty(xs@,end as int);}
    gap + end
}
