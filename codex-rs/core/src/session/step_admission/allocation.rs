//! A measured delta can be negative. Keep the shortfall separate so that
//! shares minus released context recovers the original signed measurement.
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

/// The measured request, never a mark reconstructed from replay.
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) struct Baseline {
    pub(super) model: String,
    pub(super) history_version: u64,
    pub(super) prompt_len: usize,
    pub(super) output_tokens: u64,
}

impl Baseline {
    #[cfg_attr(verus_keep_ghost, verus_spec(ok =>
        ensures
            #![verifier::proof_note("The model and history must match a nonshrinking prompt")]
            ok == (self.history_version == history_version && self.model@ == model@ && self.prompt_len <= prompt_len),
    ))]
    pub(super) fn extended_by(&self, prompt_len: usize, model: &str, history_version: u64) -> bool {
        self.history_version == history_version
            && self.model.as_str() == model
            && self.prompt_len <= prompt_len
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) struct Capture<T> {
    pub(super) response_id: String,
    pub(super) admitted: T,
}

/// The delta and the items it pays for cross the asynchronous tokenizer together.
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) struct Measurement<T> {
    delta: i128,
    admitted: T,
}

#[cfg(verus_keep_ghost)]
verus! {
impl<T> Measurement<T> {
    pub(super) closed spec fn value(&self) -> (int,T) { (self.delta as int, self.admitted) }
}
}

#[cfg_attr(verus_keep_ghost, verus_spec(out =>
    ensures
        #![verifier::proof_note("Accept only a comparable response")]
        ({
        &&& (out is Some) == (current is Some && baseline is Some && capture is Some
            && baseline->Some_0.model@ == model@ && baseline->Some_0.history_version == version
            && baseline->Some_0.prompt_len <= len && capture->Some_0.response_id@ == previous.0@)
        &&& out is Some ==> out->Some_0.value() == (
            current->Some_0 as int - previous.1 - baseline->Some_0.output_tokens, capture->Some_0.admitted)
    }),
))]
pub(super) fn measure<T>(
    baseline: Option<&Baseline>,
    previous: (&str, u64),
    capture: Option<Capture<T>>,
    model: &str,
    version: u64,
    len: usize,
    current: Option<u64>,
) -> Option<Measurement<T>> {
    let baseline = baseline?;
    let capture = capture?;
    if !baseline.extended_by(len, model, version) || capture.response_id.as_str() != previous.0 {
        return None;
    }
    let delta = i128::from(current?) - i128::from(previous.1) - i128::from(baseline.output_tokens);
    Some(Measurement {
        delta,
        admitted: capture.admitted,
    })
}

impl<T> Measurement<T> {
    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("Carry the captured arrivals unchanged")]
            *out == self.value().1,
    ))]
    pub(super) fn admitted(&self) -> &T {
        &self.admitted
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("Bill only a representable measurement")]
            ({
            let (delta,items) = self.value();
            let known = counts(local@,local.len() as int).0;
            &&& (out is Some) == (local.len()>0 && known <= u64::MAX && delta <= u64::MAX && known-delta <= u64::MAX)
            &&& out is Some ==> {
                let (bill, admitted) = out->Some_0;
                let released = match bill.basis { Basis::Shortfall(x) => x as int, _ => 0int };
                &&& admitted == items
                &&& bill.shares@.len() == local.len()
                &&& sum(bill.shares@,local.len() as int) - released == delta
            }
        }),
    ))]
    pub(super) fn bill(self, local: &[Option<u64>]) -> Option<(Bill, T)> {
        let bill = apportion(self.delta, local)?;
        Some((bill, self.admitted))
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) enum Basis {
    Single,
    Shared,
    Shortfall(u64),
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) struct Bill {
    pub(super) shares: Vec<u64>,
    pub(super) basis: Basis,
}

#[cfg(verus_keep_ghost)]
verus! {
pub(super) open spec fn sum(s: Seq<u64>, n: int) -> int
    decreases n
{
    if n <= 0 { 0 } else { sum(s,n-1) + s[n-1] }
}

pub(super) open spec fn counts(s: Seq<Option<u64>>, n: int) -> (int,int,int)
    decreases n
{
    if n <= 0 { (0,0,0) } else {
        let (known,missing,active) = counts(s,n-1);
        match s[n-1] {
            None => (known,missing+1,active+1),
            Some(x) => (known+x,missing,active+if x == 0 {0int} else {1int}),
        }
    }
}

// With media, measured shares are fixed and opaque shares split the residual
// (earlier arrivals win one-token ties). Without media only the first contributor
// may absorb rounding; a framing-only delta belongs to the step itself.
pub(super) open spec fn due(s:Seq<Option<u64>>,j:int,k:int,u:int,b:int) -> int {
    match s[j] {
        Some(x) => if u == 0 && k > 0 { (x as int * b) / k } else { x as int },
        None => if u > 0 {
            (b-k)/u + if counts(s,j).1 < (b-k)%u { 1int } else { 0int }
        } else { 0int },
    }
}

pub(super) open spec fn distribution(s:Seq<Option<u64>>, a:Seq<u64>, k:int, u:int, b:int) -> bool {
    forall|j:int| 0 <= j < s.len() ==> {
        let charge = #[trigger] a[j] as int;
        let floor = due(s,j,k,u,b);
        &&& charge >= floor
        &&& charge != floor ==> u == 0
            && ((j == 0 && k == 0) || s[j] != Some(0))
            && (forall|i:int| 0 <= i < j ==> #[trigger] s[i] == Some(0))
    }
}

proof fn append(s:Seq<u64>, x:u64, n:int)
    requires 0 <= n <= s.len(),
    ensures sum(s.push(x),n) == sum(s,n)
    decreases n
{
    if n>0 { append(s,x,n-1); }
}
proof fn credit(s:Seq<u64>, n:int, j:int, x:u64)
    requires 0 <= j < s.len(), 0 <= n <= s.len()
    ensures sum(s.update(j,x),n) == sum(s,n) + if j<n {x as int-s[j]} else {0int}
    decreases n
{
    if n > 0 { credit(s,n-1,j,x); }
}

proof fn proportional(t:int, paid:int, weight:int, part:int, k:int, budget:int)
    requires k > 0, 0 <= paid, 0 <= part, paid*k <= t*budget, part*k <= weight*budget,
    ensures (paid+part)*k <= (t+weight)*budget
{
    assert((paid+part)*k == paid*k + part*k) by(nonlinear_arith);
    assert((t+weight)*budget == t*budget + weight*budget) by(nonlinear_arith);
}

proof fn bounded(paid:int,k:int,b:int)
    requires k>0, paid*k <= k*b
    ensures paid <= b
{
    assert(paid <= b) by(nonlinear_arith) requires k>0, paid*k <= k*b;
}
}

#[cfg_attr(verus_keep_ghost, verus_spec(q =>
    requires k > 0, weight <= k,
    ensures
        #![verifier::proof_note("Round the exact weighted share down")]
        q == (weight as int * budget) / (k as int),
            q as int * k <= weight as int * budget,
))]
fn scale(weight: u64, budget: u64, k: u64) -> u64 {
    #[cfg(verus_keep_ghost)]
    proof! {
        let a = weight as int;
        let b = budget as int;
        let d = k as int;
        assert(a*b <= u128::MAX && a*b <= d*b) by(nonlinear_arith)
            requires 0 <= a <= u64::MAX, 0 <= b <= u64::MAX, a <= d;
        vstd::arithmetic::div_mod::lemma_fundamental_div_mod(a*b,d);
        assert((a*b/d)*d <= a*b) by(nonlinear_arith)
            requires 0 <= (a*b)%d, a*b == d*(a*b/d) + (a*b)%d;
        bounded(a*b/d,d,b);
    }
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_lossless,
        reason = "The proof bounds the quotient; primitive casts keep the verified MIR free of calls."
    )]
    let q = ((weight as u128) * (budget as u128) / (k as u128)) as u64;
    q
}

/// The first share is the step itself, also the fallback for framing-only deltas.
/// No measurement is published if the protocol cannot represent it.
#[cfg_attr(verus_keep_ghost, verus_spec(out =>
    ensures
        #![verifier::proof_note("Attribute the entire signed change")]
        ({
        let (known,unknown,active) = counts(local@,local.len() as int);
        &&& (out is Some) == (local.len() > 0 && known <= u64::MAX && received <= u64::MAX && known-received <= u64::MAX)
        &&& out is Some ==> {
            let bill = out->Some_0;
            let n = local.len() as int;
            &&& bill.shares@.len() == n
            &&& distribution(local@,bill.shares@,known,unknown,if known > received {known} else {received as int})
            &&& match bill.basis {
                Basis::Shortfall(x) => x > 0 && known == sum(bill.shares@,n) && known-x == received,
                Basis::Single => known <= received && active <= 1 && sum(bill.shares@,n) == received,
                Basis::Shared => known <= received && active > 1 && sum(bill.shares@,n) == received,
            }
        }
    }),
))]
fn apportion(received: i128, local: &[Option<u64>]) -> Option<Bill> {
    if local.is_empty() {
        return None;
    }
    let mut known = 0u64;
    let mut unknown = 0u64;
    let mut active = 0usize;
    let mut first = 0;
    let mut i = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            i <= local.len(), active <= i, unknown <= i, first < local.len(),
            active == 0 ==> first == 0 && known == 0,
            active > 0 ==> first < i && local@[first as int] != Some(0),
            forall|j:int| 0 <= j < (if active == 0 {i} else {first}) ==> #[trigger] local@[j] == Some(0),
            counts(local@,i as int) == (known as int, unknown as int, active as int),
        decreases local.len()-i,
    ))]
    while i < local.len() {
        let weight = local[i];
        if weight != Some(0) {
            if active == 0 {
                first = i;
            }
            active += 1;
        }
        if let Some(w) = weight {
            let Some(k) = known.checked_add(w) else {
                #[cfg(verus_keep_ghost)]
                proof! { monotone(local@,i+1,local.len() as int); }
                return None;
            };
            known = k;
        } else {
            unknown += 1;
        }
        i += 1;
    }
    if received > i128::from(u64::MAX) || received < i128::from(known) - i128::from(u64::MAX) {
        return None;
    }
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "Both deltas are range checked above."
    )]
    let (budget, basis) = if received < i128::from(known) {
        (
            known,
            Basis::Shortfall((i128::from(known) - received) as u64),
        )
    } else {
        (
            received as u64,
            if active <= 1 {
                Basis::Single
            } else {
                Basis::Shared
            },
        )
    };
    let shares = divide(budget, local, known, unknown, first);
    Some(Bill { shares, basis })
}

#[cfg(verus_keep_ghost)]
verus! {
proof fn monotone(s:Seq<Option<u64>>, a:int, b:int)
    requires 0 <= a <= b <= s.len()
    ensures counts(s,a).0 <= counts(s,b).0, counts(s,a).1 <= counts(s,b).1
    decreases b-a
{
    if a < b { monotone(s,a,b-1); }
}
}

#[cfg_attr(verus_keep_ghost, verus_spec(out =>
    requires
        first < local.len(), known <= budget,
        counts(local@,local.len() as int).0 == known,
        counts(local@,local.len() as int).1 == unknown,
        (first == 0 && known == 0) || local@[first as int] != Some(0),
        forall|j:int| 0 <= j < first ==> #[trigger] local@[j] == Some(0),
    ensures
        #![verifier::proof_note("Each share receives its due including the residual")]
        distribution(local@,out@,known as int,unknown as int,budget as int),
            out@.len() == local.len(), sum(out@,out@.len() as int) == budget,
))]
fn divide(budget: u64, local: &[Option<u64>], known: u64, unknown: u64, first: usize) -> Vec<u64> {
    let rest = budget - known;
    let (unit, mut extra) = if let Some(unit) = rest.checked_div(unknown) {
        (unit, rest % unknown)
    } else {
        (0, 0)
    };
    #[cfg(verus_keep_ghost)]
    proof! { if unknown > 0 {vstd::arithmetic::div_mod::lemma_fundamental_div_mod(rest as int,unknown as int);} }
    let mut paid = 0u64;
    let mut shares = Vec::with_capacity(local.len());
    let mut i = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            (first == 0 && known == 0) || local@[first as int] != Some(0),
            forall|j:int| 0 <= j < first ==> #[trigger] local@[j] == Some(0),
            forall|j:int| 0 <= j < i ==> #[trigger] shares@[j] == due(local@,j,known as int,unknown as int,budget as int),
            unknown > 0 ==> unit == (budget-known)/(unknown as int),
            unknown > 0 ==> extra == if counts(local@,i as int).1 < (budget-known)%(unknown as int) {
                (budget-known)%(unknown as int) - counts(local@,i as int).1
            } else { 0int },
            first < local.len(), known <= budget, rest == budget-known,
            i <= local.len(), shares@.len() == i, paid == sum(shares@, i as int),
            paid <= budget, counts(local@,i as int).0 >= 0, counts(local@,i as int).1 >= 0,
            first < i ==> shares@[first as int] <= paid,
            counts(local@,local.len() as int).0 == known,
            counts(local@,local.len() as int).1 == unknown,
            unknown == 0 && known > 0 ==> paid as int * known <= counts(local@,i as int).0 * budget,
            unknown == 0 && known == 0 ==> paid == 0,
            unknown > 0 ==> paid + extra + (unknown-counts(local@,i as int).1)*unit == counts(local@,i as int).0 + rest,
            unknown > 0 ==> extra <= unknown-counts(local@,i as int).1,
        decreases local.len()-i,
    ))]
    while i < local.len() {
        #[cfg(verus_keep_ghost)]
        proof! { monotone(local@,i+1,local.len() as int); }
        let share = if let Some(w) = local[i] {
            if unknown == 0 && known > 0 {
                scale(w, budget, known)
            } else {
                w
            }
        } else {
            #[cfg(verus_keep_ghost)]
            proof! {
                let seen = counts(local@, i as int).1;
                assert(unknown > 0);
                assert((unknown-seen)*unit >= unit) by(nonlinear_arith)
                    requires unknown-seen >= 1, unit >= 0;
            }
            let bonus = extra.min(1);
            extra -= bonus;
            unit + bonus
        };
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(share == due(local@,i as int,known as int,unknown as int,budget as int));
            append(shares@,share,i as int);
            let a = counts(local@,i as int);
            let b = counts(local@,i+1);
            if unknown==0 && known>0 {
                proportional(a.0,paid as int,b.0-a.0,share as int,known as int,budget as int);
                assert(b.0*budget <= known as int*budget) by(nonlinear_arith)
                    requires b.0 <= known, budget >= 0;
                bounded(paid+share,known as int,budget as int);
            } else if unknown>0 {
                assert((unknown-b.1)*unit >= 0) by(nonlinear_arith) requires b.1 <= unknown, unit >= 0;
                if local@[i as int] is None {
                    assert((unknown-a.1)*unit == (unknown-b.1)*unit + unit) by(nonlinear_arith)
                        requires b.1 == a.1+1;
                }
                assert(paid+share+extra+(unknown-b.1)*unit == b.0+rest);
            }
        }
        paid += share;
        shares.push(share);
        i += 1;
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        if unknown > 0 {
            let a = counts(local@,i as int);
            assert(a.1 == unknown);
            assert(extra == 0);
            assert((unknown-a.1)*unit == 0) by(nonlinear_arith) requires unknown == a.1;
            assert(paid == budget);
        }
    }
    let amount = shares[first] + (budget - paid);
    #[cfg(verus_keep_ghost)]
    proof! { credit(shares@,i as int,first as int,amount); }
    shares[first] = amount;
    shares
}
