//! Discrete water filling in ascending demand order. The caller sorts only
//! indices, so equal caps need no stable tie break and output order never changes.
#[cfg(verus_keep_ghost)]
use vstd::math::min;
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
// Count only the first t bytes of each section. This rank curve determines
// the entire sorted grant vector, without imposing an arbitrary tie break.
pub(super) open spec fn volume(a:Seq<usize>, n:int, t:int) -> int
    decreases n
{
    if n <= 0 {0} else {volume(a,n-1,t) + min(a[n-1] as int,t)}
}

pub(super) open spec fn rank(a:Seq<usize>, t:int) -> int {
    volume(a,a.len() as int,t)
}

pub(super) open spec fn optimal(a:Seq<usize>, d:Seq<usize>, b:int) -> bool {
    &&& a.len() == d.len()
    &&& forall|i:int| 0 <= i < a.len() ==> #[trigger] a[i] <= d[i]
    &&& forall|t:int| 0 <= t ==> #[trigger] rank(a,t) == min(b,rank(d,t))
}

proof fn erase(a:Seq<usize>, n:int, k:int)
    requires 0 <= n <= a.len(), 0 <= k < a.len()
    ensures volume(a.update(k,0),n,usize::MAX as int) == volume(a,n,usize::MAX as int) - if k<n {a[k] as int} else {0int}
    decreases n
{
    if n > 0 { erase(a,n-1,k); }
}

// Strip the sorted traversal one index at a time, accounting in the original order.
proof fn account(a:Seq<usize>, d:Seq<usize>, o:Seq<usize>, n:int)
    requires sorted(d,o), a.len()==o.len(), 0 <= n <= o.len(),
        forall|i:int| 0 <= i < a.len() && #[trigger] a[i] != 0 ==> exists|j:int| 0 <= j < n && #[trigger] o[j] == i,
    ensures rank(a,usize::MAX as int) == total(a,o,n)
    decreases n
{
    if n == 0 {
        zeroes(a,a.len() as int);
    } else {
        let k = o[n-1] as int;
        let b = a.update(k,0);
        assert forall|i:int| 0 <= i < b.len() && #[trigger] b[i] != 0 implies
            exists|j:int| 0 <= j < n-1 && #[trigger] o[j] == i by {
            assert(a[i] != 0);
            let j = choose|j:int| 0 <= j < n && #[trigger] o[j] == i;
            assert(j != n-1);
        }
        account(b,d,o,n-1);
        prefix(a,b,o,n-1);
        erase(a,a.len() as int,k);
    }
}

proof fn zeroes(a:Seq<usize>, n:int)
    requires 0 <= n <= a.len(), forall|i:int| 0 <= i < a.len() ==> #[trigger] a[i] == 0
    ensures volume(a,n,usize::MAX as int) == 0
    decreases n
{
    if n>0 { zeroes(a,n-1); }
}

proof fn compare(a:Seq<usize>, d:Seq<usize>, n:int, s:int, t:int)
    requires a.len() == d.len(), 0 <= n <= a.len(),
        forall|i:int| 0 <= i < n ==> min(#[trigger] a[i] as int,s) <= min(d[i] as int,t),
    ensures volume(a,n,s) <= volume(d,n,t)
    decreases n
{
    if n>0 { compare(a,d,n-1,s,t); }
}

pub(super) open spec fn included(o:Seq<usize>,i:int) -> bool {
    exists|j:int| 0 <= j < o.len() && #[trigger] o[j] == i
}

pub(super) open spec fn complete(o:Seq<usize>) -> bool {
    forall|i:int| 0 <= i < o.len() ==> #[trigger] included(o,i)
}

// No separate permutation assumption: delete the last position and identify
// its value with the last possible value. Injectivity survives the shrink.
proof fn onto(o:Seq<usize>, i:int)
    requires
        0 <= i < o.len(),
        forall|k:int| 0 <= k < o.len() ==> #[trigger] o[k] < o.len(),
        forall|k:int,l:int| 0 <= k < l < o.len() ==> #[trigger] o[k] != #[trigger] o[l],
    ensures included(o,i)
    decreases o.len()
{
    let n = o.len()-1;
    let last = o[n];
    if i == last {
        assert(o[n] == i);
        return;
    }
    let p = Seq::new(n as nat, |k:int| if o[k] == n {last} else {o[k]});
    assert forall|k:int,l:int| 0 <= k < l < n implies #[trigger] p[k] != #[trigger] p[l] by {
        assert(o[k] != o[n] && o[l] != o[n]);
    }
    let target = if i == n {last as int} else {i};
    onto(p,target);
    let k = choose|k:int| 0 <= k < p.len() && #[trigger] p[k] == target;
    assert(o[k] == i);
}

proof fn certify(a:Seq<usize>, d:Seq<usize>, o:Seq<usize>, b:int, rest:int)
    requires sorted(d,o), a.len()==d.len(), rest>=0,
        total(a,o,o.len() as int)+rest==b,
        fair(a,d,o,o.len() as int,rest),
        complete(o),
    ensures
        #![verifier::proof_note("The fair allocation is optimal")]
        optimal(a,d,b)
{
    let top = usize::MAX as int;
    let n = o.len() as int;
    assert forall|i:int| 0 <= i < n && #[trigger] a[i] != 0 implies included(o,i) by {}
    account(a,d,o,n);
    assert forall|i:int| 0 <= i < n implies {
        &&& #[trigger] a[i] <= d[i]
        &&& a[i] < d[i] ==> rest == 0 && forall|j:int| 0 <= j < n ==> #[trigger] a[j] <= a[i]+1
    } by {
        assert(included(o,i));
        let p = choose|p:int| 0 <= p < n && #[trigger] o[p] == i;
        assert forall|j:int| 0 <= j < n && a[i] < d[i] implies #[trigger] a[j] <= a[i]+1 by {
            assert(included(o,j));
            let q = choose|q:int| 0 <= q < n && #[trigger] o[q] == j;
        }
    }
    // Either the threshold clips no grant and all bytes were spent, or every
    // demand is satisfied up to the threshold. Integrality matters here.
    assert forall|t:int| 0 <= t implies #[trigger] rank(a,t) == min(b,rank(d,t)) by {
        compare(a,d,n,t,t);
        compare(a,a,n,t,top);
        if exists|i:int| 0 <= i < n && a[i] < d[i] && a[i] < t {
            let i = choose|i:int| 0 <= i < n && a[i] < d[i] && a[i] < t;
            compare(a,a,n,top,t);
        } else {
            compare(d,a,n,t,t);
        }
    }
}

// A competitor need not respect our intermediate grants, only the original
// demands, each emission's cap, and the global cap. The same proof composes
// through any number of nested (non-crossing) budgets.
pub(super) open spec fn dominates(a:Seq<usize>, x:Seq<usize>) -> bool {
    a.len() == x.len() && forall|t:int| 0 <= t ==> #[trigger] rank(a,t) >= rank(x,t)
}

proof fn concat(a:Seq<usize>, c:Seq<usize>, n:int, t:int)
    requires 0 <= n <= c.len(),
    ensures volume(a+c,a.len()+n,t) == rank(a,t) + volume(c,n,t)
    decreases n
{
    if n > 0 {
        concat(a,c,n-1,t);
    } else {
        cut_prefix(a,c,a.len() as int,t);
    }
}

proof fn cut_prefix(a:Seq<usize>, c:Seq<usize>, n:int, t:int)
    requires 0 <= n <= a.len(),
    ensures volume(a+c,n,t) == volume(a,n,t)
    decreases n
{
    if n>0 { cut_prefix(a,c,n-1,t); }
}

pub(super) proof fn cap(a:Seq<usize>, d:Seq<usize>, b:int, x:Seq<usize>)
    requires optimal(a,d,b), dominates(d,x), rank(x,usize::MAX as int) <= b,
    ensures
        #![verifier::proof_note("The capped allocation dominates every feasible rival")]
        dominates(a,x), rank(a,usize::MAX as int) <= b
{
    assert forall|t:int| 0 <= t implies #[trigger] rank(a,t) >= rank(x,t) by {
        compare(x,x,x.len() as int,t,usize::MAX as int);
    }
}

pub(super) proof fn append_group(prefix:Seq<usize>, rival:Seq<usize>, a:Seq<usize>, d:Seq<usize>, b:Option<usize>, x:Seq<usize>)
    requires
        dominates(prefix,rival),
        x.len() == d.len(),
        forall|i:int| 0 <= i < x.len() ==> #[trigger] x[i] <= d[i],
        match b {
            Some(limit) => optimal(a,d,limit as int) && rank(x,usize::MAX as int) <= limit,
            None => a == d,
        },
    ensures
        #![verifier::proof_note("Group caps preserve the prefix comparison")]
        dominates(prefix+a,rival+x)
{
    assert forall|t:int| 0 <= t implies #[trigger] rank(d,t) >= rank(x,t) by {
        compare(x,d,x.len() as int,t,t);
    }
    if let Some(limit) = b { cap(a,d,limit as int,x); }
    assert forall|t:int| 0 <= t implies #[trigger] rank(prefix+a,t) >= rank(rival+x,t) by {
        assert(dominates(a,x));
        assert(rank(a,t) >= rank(x,t));
        assert(rank(prefix,t) >= rank(rival,t));
        concat(prefix,a,a.len() as int,t);
        concat(rival,x,x.len() as int,t);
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
        #![verifier::proof_note("No feasible allocation has greater clipped volume")]
        optimal(final(limits)@,old(limits)@,budget as int),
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
    #[cfg(verus_keep_ghost)]
    proof! {
        assert forall|k:int| 0 <= k < order.len() implies #[trigger] included(order@,k) by {
            onto(order@,k);
        }
        certify(limits@,old(limits)@,order@,budget as int,remaining as int);
    }
    remaining
}
