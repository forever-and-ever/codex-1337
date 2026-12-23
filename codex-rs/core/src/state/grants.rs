//! Installation of an already intersected, environment-specific profile.
//! The review requirement and the grant are published under the same lock.
#[cfg(verus_keep_ghost)]
use crate::key_view::key_view;
use codex_protocol::request_permissions::PermissionGrantScope;
use std::collections::HashMap;
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, Default))]
pub(crate) struct Grants<P> {
    profiles: HashMap<String, P>,
    strict: bool,
}

#[cfg(verus_keep_ghost)]
verus! {
broadcast use crate::key_view::group_key_view;

impl<P> Grants<P> {
    pub(crate) closed spec fn entries(&self) -> Map<Seq<char>, P> { key_view(&self.profiles) }
    pub(crate) closed spec fn valid(&self) -> bool { vstd::std_specs::hash::hash_map_inv(&self.profiles) }
    pub(crate) closed spec fn review(&self) -> bool { self.strict }
}
}

#[cfg_attr(verus_keep_ghost, verus_spec(out =>
    ensures
        #![verifier::proof_note("Only the originating turn may hold grants contingent on strict review")]
        out == match scope {
            PermissionGrantScope::Turn => Some(turn),
            PermissionGrantScope::Session if strict => None,
            PermissionGrantScope::Session => Some(session),
        },
))]
pub(crate) fn destination<'a, T>(
    scope: PermissionGrantScope,
    strict: bool,
    turn: &'a T,
    session: &'a T,
) -> Option<&'a T> {
    if !scope.supports_review(strict) {
        return None;
    }
    Some(match scope {
        PermissionGrantScope::Turn => turn,
        PermissionGrantScope::Session => session,
    })
}

impl<P> Grants<P> {
    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        requires self.valid(),
        ensures out == (self.entries().len() == 0),
    ))]
    pub(crate) fn is_empty(&self) -> bool {
        self.profiles.is_empty()
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        requires self.valid(),
        ensures
            #![verifier::proof_note("Look up exactly the selected executor")]
            out is Some == self.entries().contains_key(environment@),
            out is Some ==> *(out->Some_0) == self.entries()[environment@],
    ))]
    pub(crate) fn get(&self, environment: &str) -> Option<&P> {
        self.profiles.get(environment)
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(out => ensures out == self.review()))]
    pub(crate) fn requires_review(&self) -> bool {
        self.strict
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(
        requires old(self).valid(),
        ensures
            #![verifier::proof_note("A publication affects only one executor and cannot relax strict review")]
            final(self).valid(),
            final(self).entries() == match merged {
                Some(p) => old(self).entries().insert(environment@, p),
                None => old(self).entries(),
            },
            final(self).review() == (old(self).review() || strict),
    ))]
    pub(crate) fn publish(&mut self, environment: &str, merged: Option<P>, strict: bool) {
        if let Some(permissions) = merged {
            self.profiles.insert(environment.to_string(), permissions);
        }
        self.strict |= strict;
    }
}
