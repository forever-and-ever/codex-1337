//! Admission decisions shared by the embedded server and the operator.
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

/// A fork must name a bound source. A resume never derives membership from history.
#[cfg_attr(verus_keep_ghost, verus_spec(out =>
    ensures
        #![verifier::proof_note("Resume cannot mint authority; only an independent creation starts a family")]
        out == if resume { prior } else if prior.is_some() { None } else { origin },
))]
pub(super) fn join(resume: bool, prior: Option<u128>, origin: Option<u128>) -> Option<u128> {
    if resume {
        prior
    } else if prior.is_some() {
        None
    } else {
        origin
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(out =>
    ensures
        #![verifier::proof_note("Only the displayed revision and live request can publish. Only management can clear the table.")]
        out.is_some() <==> family == current && expected == actual && actual < u64::MAX
            && request == pending && (request.is_none() || kept > 0),
        out.is_some() ==> out.unwrap() as int == actual as int + 1,
))]
pub(super) fn advance(
    family: u128,
    current: u128,
    expected: u64,
    actual: u64,
    request: Option<u128>,
    pending: Option<u128>,
    kept: usize,
) -> Option<u64> {
    if family == current
        && expected == actual
        && actual < u64::MAX
        && request == pending
        && (request.is_none() || kept > 0)
    {
        Some(actual + 1)
    } else {
        None
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(out =>
    ensures
        #![verifier::proof_note("A prepared payload cannot move to a different family or across an edit")]
        out.is_some() <==> owner == family && planned == current,
        out.is_some() ==> out.unwrap() == payload,
))]
pub(super) fn release<T>(
    owner: u128,
    family: u128,
    planned: u64,
    current: u64,
    payload: T,
) -> Option<T> {
    if owner == family && planned == current {
        Some(payload)
    } else {
        None
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(out =>
    ensures
        #![verifier::proof_note("Either boundary suffices; disappearance cannot uncover an original cut")]
        out ==> !covered && (selected || present),
        selected || present ==> out || covered,
        covered ==> !out,
))]
pub(super) fn cut(selected: bool, present: bool, covered: bool) -> bool {
    (selected || present) && !covered
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Clone, Copy)]
pub(super) enum Pair {
    Files,
    Trees,
    Mixed,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Clone, Copy)]
pub(super) enum Identity {
    Original,
    SameMount,
    OtherMount,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) enum Refusal {
    Kind,
    Mount,
    Replaced,
    ReadOnly,
}

#[cfg_attr(verus_keep_ghost, verus_spec(out =>
    ensures
        #![verifier::proof_note("Only interactive regular files may change objects on the same mount; no grant can cross a mount, change kind or lose its write bit")]
        out.is_ok() <==> !(pair is Mixed) && (!grant || !read_only)
            && (identity is Original || (interactive && pair is Files && identity is SameMount)),
        out is Ok ==> out->Ok_0 == grant,
))]
pub(super) fn writable(
    grant: bool,
    interactive: bool,
    pair: Pair,
    identity: Identity,
    read_only: bool,
) -> Result<bool, Refusal> {
    match (pair, identity) {
        (Pair::Mixed, _) => Err(Refusal::Kind),
        (_, Identity::OtherMount) => Err(Refusal::Mount),
        (Pair::Trees, Identity::SameMount) => Err(Refusal::Replaced),
        (Pair::Files, Identity::SameMount) if !interactive => Err(Refusal::Replaced),
        _ if grant && read_only => Err(Refusal::ReadOnly),
        _ => Ok(grant),
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(out =>
    ensures
        #![verifier::proof_note("A working copy cannot install itself or outlive its review")]
        out.is_some() <==> edits > 0 && request == pending && attended && shown == current,
        out.is_some() ==> out.unwrap() == contents,
))]
pub(super) fn install<T>(
    edits: usize,
    request: Option<u128>,
    pending: Option<u128>,
    attended: bool,
    shown: u64,
    current: u64,
    contents: T,
) -> Option<T> {
    if edits > 0 && request == pending && attended && shown == current {
        Some(contents)
    } else {
        None
    }
}
