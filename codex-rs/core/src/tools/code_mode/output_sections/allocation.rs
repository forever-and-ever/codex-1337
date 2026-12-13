//! Discrete water filling in ascending demand order. The caller sorts only
//! indices, so equal caps need no stable tie break and output order never changes.
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {
pub(super) open spec fn sorted(d: Seq<usize>, order: Seq<usize>) -> bool {
    &&& d.len() == order.len()
    &&& forall|i:int| 0 <= i < order.len() ==> #[trigger] order[i] < d.len()
    &&& forall|i:int,j:int| 0 <= i < j < order.len() ==>
        #[trigger] order[i] != #[trigger] order[j] && d[order[i] as int] <= d[order[j] as int]
}

pub(super) open spec fn total(a: Seq<usize>, o: Seq<usize>, n: int) -> int
    decreases n
{
    if n <= 0 { 0 } else { total(a,o,n-1) + a[o[n-1] as int] }
}

proof fn prefix(a: Seq<usize>, b: Seq<usize>, o: Seq<usize>, n: int)
    requires 0 <= n <= o.len(), forall|j:int| 0 <= j < n ==> a[#[trigger] o[j] as int] == b[o[j] as int],
    ensures total(a,o,n) == total(b,o,n)
    decreases n
{
    if n > 0 { prefix(a,b,o,n-1); }
}

// Every unsatisfied grant is within one byte of the largest grant. The
// remaining average stays between each grant and each unsatisfied grant + 1.
pub(super) open spec fn fair(a: Seq<usize>, d: Seq<usize>, o: Seq<usize>, n: int, rest: int) -> bool {
    &&& forall|i:int| 0 <= i < n ==> {
        let k = #[trigger] o[i] as int;
        &&& a[k] <= d[k]
        &&& a[k] * (o.len()-n) <= rest
        &&& a[k] < d[k] ==> rest <= (a[k]+1)*(o.len()-n)
    }
    &&& forall|i:int,j:int| 0 <= i < j < n ==> {
        let k = #[trigger] o[i] as int;
        let l = #[trigger] o[j] as int;
        &&& a[k] <= a[l]
        &&& a[k] < d[k] ==> a[l] <= a[k]+1
    }
}
proof fn advance(r:int, n:int, x:int, cap:int, a:int, demand:int)
    requires
        n > 0, 0 <= a <= demand <= cap, a*n <= r,
        a < demand ==> r <= (a+1)*n,
        x <= cap, x*n <= r, x < cap ==> r < (x+1)*n,
    ensures
        a <= x, a*(n-1) <= r-x,
        a < demand ==> x <= a+1 && r-x <= (a+1)*(n-1),
{
    assert(a <= x) by(nonlinear_arith)
        requires n > 0, a <= cap, a*n <= r, x < cap ==> r < (x+1)*n;
    assert(a*(n-1) <= r-x) by(nonlinear_arith)
        requires a <= x, n > 0, x*n <= r;
    if a < demand {
        assert(x <= a+1) by(nonlinear_arith)
            requires n > 0, x*n <= r, r <= (a+1)*n;
        if x == a {
            assert(r-x <= (a+1)*(n-1)) by(nonlinear_arith)
                requires x == a, r < (x+1)*n;
        } else {
            assert(r-x <= (a+1)*(n-1)) by(nonlinear_arith)
                requires a < x, r <= (a+1)*n;
        }
    }
}
}

#[cfg_attr(verus_keep_ghost, verus_spec(rest =>
    requires sorted(old(limits)@,order@),
    ensures
        final(limits)@.len() == order.len(),
        total(final(limits)@,order@,order.len() as int) + rest == budget,
        fair(final(limits)@,old(limits)@,order@,order.len() as int,rest as int),
))]
pub(super) fn fill(limits: &mut [usize], order: &[usize], budget: usize) -> usize {
    let mut remaining = budget;
    let mut i = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            sorted(old(limits)@,order@), limits@.len() == order.len(), i <= order.len(),
            total(limits@,order@,i as int) + remaining == budget,
            fair(limits@,old(limits)@,order@,i as int,remaining as int),
            forall|j:int| i <= j < order.len() ==> limits@[#[trigger] order@[j] as int] == old(limits)@[order@[j] as int],
        decreases order.len() - i,
    ))]
    while i < order.len() {
        let index = order[i];
        let n = order.len() - i;
        let cap = limits[index];
        let grant = cap.min(remaining / n);
        #[cfg(verus_keep_ghost)]
        proof_decl! { let ghost before = limits@; }
        limits[index] = grant;
        #[cfg(verus_keep_ghost)]
        proof! {
            let r = remaining as int;
            let x = grant as int;
            let m = n as int;
            vstd::arithmetic::div_mod::lemma_fundamental_div_mod(r,m);
            assert(x*m <= r && (x < cap ==> r < (x+1)*m)) by(nonlinear_arith)
                requires x <= r/m, x < cap ==> x == r/m, r == m*(r/m) + r%m, 0 <= r%m < m;
            assert(x <= r && x*(m-1) <= r-x && (x < cap ==> r-x <= (x+1)*(m-1))) by(nonlinear_arith)
                requires 0 <= x, m > 0, x*m <= r, x < cap ==> r < (x+1)*m;
            assert forall|j:int| 0 <= j < i implies {
                let k = #[trigger] order@[j] as int;
                let a = before[k] as int;
                &&& limits@[k] == a
                &&& a <= x
                &&& a*(m-1) <= r-x
                &&& a < old(limits)@[k] ==> x <= a+1 && r-x <= (a+1)*(m-1)
            } by {
                let k = order@[j] as int;
                advance(r,m,x,cap as int,before[k] as int,old(limits)@[k] as int);
            }
            prefix(before,limits@,order@,i as int);
            assert(fair(limits@,old(limits)@,order@,i+1,r-x));
        }
        remaining -= grant;
        i += 1;
    }
    remaining
}
