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
            (out is Some) == (permits(router,key(name)) && permits(startup,key(name))),
            out is Some ==> out->Some_0.binding() == (name, registration),
    ))]
pub(super) fn issue<'a, T>(
    router: &ToolPolicy,
    startup: &ToolPolicy,
    name: &'a ToolName,
    registration: &'a T,
) -> Option<Grant<'a, T>> {
    if router.allows(name) && startup.allows(name) {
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
            #![verifier::proof_note("The invoked key selects the original registration or nothing")]
            out == if key(self.binding().0) == key(invoked) {Some(self.binding().1)} else {None},
    ))]
    pub(super) fn redeem(self, invoked: &ToolName) -> Option<&'a T> {
        if self.key.same_identity(invoked) {
            Some(self.registration)
        } else {
            None
        }
    }
}
