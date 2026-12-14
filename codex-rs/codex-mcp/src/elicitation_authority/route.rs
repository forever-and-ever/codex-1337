//! A human-only request may be refused, but cannot acquire an automatic
//! answer from connection settings. Only the issuing reviewer can be polled.
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub enum Prepared<A, R> {
    /// Codex has no issuing turn.
    Human,
    /// Standalone host with connection policy and no reviewer.
    Connection,
    Issued {
        authority: A,
        review: R,
    },
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Clone, Copy)]
pub(crate) enum Policy {
    Disabled,
    Interactive,
    Never,
    FullAccess,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Clone, Copy)]
pub(crate) enum Form {
    Confirmation,
    Forwardable,
    Other,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Route<R> {
    Decline,
    StrictDecline,
    Human,
    Accept,
    Review(R),
    Strict(R),
}

#[cfg_attr(verus_keep_ghost, verus_spec(out =>
    ensures
        #![verifier::proof_note("Neither an idle Codex session nor an explicit demand for input can mint a decision")]
        (source is Human || human) ==> out is Human || out is Decline || out is StrictDecline,
        (out is Accept) == (!strict && !human && !(source is Human)
            && policy is FullAccess && form is Confirmation),
        (out is Strict) == (strict && !human && source is Issued && !(policy is Disabled)),
        (out is Review) == (!strict && !human && source is Issued && policy is Interactive),
        (out is Human) == (!strict && (
            (policy is Interactive && (human || !(source is Issued)))
            || (policy is FullAccess && form is Forwardable))),
        match out {
            Route::Review(r) | Route::Strict(r) => match source {
                Prepared::Issued { review, .. } => review == r,
                _ => false,
            },
            _ => true,
        },
        strict ==> out is Strict || out is StrictDecline,
))]
pub(crate) fn route<A, R>(
    source: Prepared<A, R>,
    policy: Policy,
    form: Form,
    strict: bool,
    human: bool,
) -> Route<R> {
    if strict {
        return match source {
            Prepared::Issued { review, .. } if !human && !matches!(policy, Policy::Disabled) => {
                Route::Strict(review)
            }
            _ => Route::StrictDecline,
        };
    }
    match policy {
        Policy::Disabled | Policy::Never => Route::Decline,
        Policy::Interactive => match source {
            Prepared::Issued { review, .. } if !human => Route::Review(review),
            _ => Route::Human,
        },
        Policy::FullAccess => match form {
            Form::Forwardable => Route::Human,
            Form::Confirmation if !human && !matches!(source, Prepared::Human) => Route::Accept,
            _ => Route::Decline,
        },
    }
}
