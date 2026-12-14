//! The two writes have different authority. Moving the head can only arm a
//! watch. A later prompt witnessed on that generation may publish a sibling.
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Debug)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) enum Refusal {
    Stale,
    Exhausted,
    WrongRoot,
    WrongLeaf,
}

#[cfg_attr(verus_keep_ghost, verus_spec(out =>
    ensures
        #![verifier::proof_note("Advance only a matching representable generation")]
        (out is Ok) == (current == expected && current < i64::MAX),
        out is Ok ==> out->Ok_0 == current + 1,
        (out == Err(Refusal::Stale)) == (current != expected),
))]
fn advance(current: i64, expected: i64) -> Result<i64, Refusal> {
    if current != expected {
        return Err(Refusal::Stale);
    }
    current.checked_add(1).ok_or(Refusal::Exhausted)
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub enum Move<R, P, L> {
    Begin { root: Option<R>, pending: P },
    Checkout { path: L, watch_offset: Option<u64> },
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) enum Watch<P, L> {
    Edit(P),
    Visit(L, Option<u64>),
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) struct Switch<R, P, L> {
    pub(super) next: i64,
    pub(super) root: Option<R>,
    pub(super) watch: Watch<P, L>,
}

impl<R, P, L> Move<R, P, L> {
    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("Advance the selected generation with the correct root")]
            ({
            let head = if current is None {0i64} else {current->Some_0};
            let root = match self { Move::Begin {root,..} => root, _ => None };
            &&& (out is Ok) == (head == expected && head < i64::MAX && (current is None) == (root is Some))
            &&& (out == Err(Refusal::Stale)) == (head != expected)
            &&& out is Ok ==> {
                let change = out->Ok_0;
                &&& change.next == head + 1
                &&& change.root == root
                &&& change.watch == match self {
                    Move::Begin {pending,..} => Watch::Edit(pending),
                    Move::Checkout {path,watch_offset} => Watch::Visit(path,watch_offset),
                }
            }
        }),
    ))]
    pub(super) fn plan(
        self,
        current: Option<i64>,
        expected: i64,
    ) -> Result<Switch<R, P, L>, Refusal> {
        let next = advance(current.unwrap_or(0), expected)?;
        let (root, watch) = match self {
            Self::Begin { root, pending } => (root, Watch::Edit(pending)),
            Self::Checkout { path, watch_offset } => (None, Watch::Visit(path, watch_offset)),
        };
        if root.is_some() != current.is_none() {
            return Err(Refusal::WrongRoot);
        }
        Ok(Switch { next, root, watch })
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) enum Admission<P> {
    Publish(P),
    Touch,
}

#[cfg_attr(verus_keep_ghost, verus_spec(out =>
    ensures
        (out == Err(Refusal::Stale)) == (current != expected),
        #![verifier::proof_note("Publish only against the expected rollout")]
        (out is Ok) == (current == expected && current < i64::MAX && match pending {
            Some((leaf,_)) => leaf == observed,
            None => true,
        }),
        out is Ok ==> {
            let (next,action) = out->Ok_0;
            &&& next == current+1
            &&& action == match pending { Some((_,p)) => Admission::Publish(p), None => Admission::Touch }
        },
))]
pub(super) fn observe<P>(
    current: i64,
    expected: i64,
    observed: u128,
    pending: Option<(u128, P)>,
) -> Result<(i64, Admission<P>), Refusal> {
    let next = advance(current, expected)?;
    let action = match pending {
        Some((leaf, p)) if leaf == observed => Admission::Publish(p),
        Some(_) => return Err(Refusal::WrongLeaf),
        None => Admission::Touch,
    };
    Ok((next, action))
}
