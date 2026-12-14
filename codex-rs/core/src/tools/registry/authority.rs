//! A handler can run only with the registration checked against both policies.
//! Consume the grant after hooks, so it cannot follow a rewritten tool name.
#[cfg(verus_keep_ghost)]
use crate::ToolName;
#[cfg(verus_keep_ghost)]
use crate::selection::{ToolPolicy, key, permits};
#[cfg(not(verus_keep_ghost))]
use codex_extension_api::ToolPolicy;
#[cfg(not(verus_keep_ghost))]
use codex_tools::ToolName;
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) struct Grant<'a, T> {
    key: &'a ToolName,
    registration: &'a T,
}

#[cfg(verus_keep_ghost)]
verus! {
impl<'a,T> Grant<'a,T> {
    pub(super) closed spec fn binding(&self) -> (&'a ToolName, &'a T) {
        (self.key, self.registration)
    }
}
}

#[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("Both policies must admit this key")]
            (out is Some) == (key(requested) == key(entry.0) &&
                permits(router,key(requested)) && permits(startup,key(requested))),
            out is Some ==> out->Some_0.binding() == entry,
    ))]
pub(super) fn issue<'a, T>(
    router: &ToolPolicy,
    startup: &ToolPolicy,
    requested: &ToolName,
    entry: (&'a ToolName, &'a T),
) -> Option<Grant<'a, T>> {
    let (name, registration) = entry;
    if name.same_identity(requested) && router.allows(name) && startup.allows(name) {
        Some(Grant {
            key: name,
            registration,
        })
    } else {
        None
    }
}

impl<'a, T> Grant<'a, T> {
    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("Keep the selected registration")]
            out == self.binding().1,
    ))]
    pub(super) fn registration(&self) -> &'a T {
        self.registration
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("Redeem only for the original key, keeping both the handler and the prepared input")]
            out == if key(self.binding().0) == key(invoked) {Some((self.binding().1, input))} else {None},
    ))]
    pub(super) fn redeem<'b, I>(self, invoked: &ToolName, input: &'b I) -> Option<(&'a T, &'b I)> {
        if self.key.same_identity(invoked) {
            Some((self.registration, input))
        } else {
            None
        }
    }
}
