//! Only an ordinary human or hook approval covers a retry. One-time
//! checkpoints, strict review and every network decision require fresh evidence.
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
pub(crate) enum ApprovalResolutionSource {
    Hook,
    Guardian,
    User,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Clone, Copy)]
pub(super) enum Allowed {
    Neither,
    NetworkOnly,
    Either,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) enum Denial<N> {
    Local,
    Network(N),
    Unresolved,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) enum Retry<N> {
    Inherit,
    Ask,
    Network {
        context: N,
        retain_sandbox: bool,
        human_checkpoint: bool,
    },
}

#[cfg_attr(verus_keep_ghost, verus_spec(out =>
    ensures
        #![verifier::proof_note("A retry either inherits explicit authority or obtains a fresh decision for the same cause")]
        (out is Some) == ((denial is Local && allowed is Either && !protected)
            || (denial is Network && !(allowed is Neither))),
        match out {
            Some(Retry::Network { context, retain_sandbox, human_checkpoint }) =>
                denial == Denial::Network(context) && retain_sandbox == protected
                    && human_checkpoint == human_once,
            Some(Retry::Inherit) | Some(Retry::Ask) => denial is Local && !protected,
            None => true,
        },
        (out == Some(Retry::Inherit)) == (
            denial is Local && allowed is Either && !protected && !human_once && !strict
            && (prior == Some(ApprovalResolutionSource::User) || prior == Some(ApprovalResolutionSource::Hook))
        ),
))]
pub(super) fn plan<N>(
    denial: Denial<N>,
    allowed: Allowed,
    protected: bool,
    prior: Option<ApprovalResolutionSource>,
    human_once: bool,
    strict: bool,
) -> Option<Retry<N>> {
    if matches!(allowed, Allowed::Neither) {
        return None;
    }
    match denial {
        Denial::Unresolved => None,
        Denial::Network(context) => Some(Retry::Network {
            context,
            retain_sandbox: protected,
            human_checkpoint: human_once,
        }),
        Denial::Local if protected || matches!(allowed, Allowed::NetworkOnly) => None,
        Denial::Local
            if !human_once
                && !strict
                && matches!(
                    prior,
                    Some(ApprovalResolutionSource::User | ApprovalResolutionSource::Hook)
                ) =>
        {
            Some(Retry::Inherit)
        }
        Denial::Local => Some(Retry::Ask),
    }
}
