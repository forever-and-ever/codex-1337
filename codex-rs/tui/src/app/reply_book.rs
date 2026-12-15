//! A connection has one pending reply per (thread, typed RPC ID). Replays
//! cannot replace the original recipient. A withdrawal has no answer body.
use std::collections::HashMap;
use std::hash::Hash;
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;
#[cfg(verus_keep_ghost)]
use vstd::std_specs::cmp::PartialEqSpec;
#[cfg(verus_keep_ghost)]
use vstd::std_specs::hash::hash_map_inv;
#[cfg(verus_keep_ghost)]
use vstd::std_specs::hash::obeys_key_model;

#[cfg_attr(not(verus_keep_ghost), derive(Debug, Clone, Copy, PartialEq, Eq))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Prompt<Q, M> {
    Command,
    Patch,
    Permissions,
    Question(Q),
    Mcp(M),
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) struct Wait<Q, R> {
    pub(super) prompt: Prompt<Q, String>,
    pub(super) reply: R,
}

#[cfg(verus_keep_ghost)]
verus! {
broadcast use vstd::std_specs::hash::axiom_key_model_implies_obeys_eq;

impl<Q> Prompt<Q, String> {
    pub(crate) open spec fn accepts(&self, answer:Prompt<(),&str>) -> bool {
        match (self,answer) {
            (Prompt::Command, Prompt::Command) | (Prompt::Patch,Prompt::Patch)
            | (Prompt::Permissions,Prompt::Permissions) | (Prompt::Question(_),Prompt::Question(_)) => true,
            (Prompt::Mcp(server),Prompt::Mcp(name)) => server@ == name@,
            _ => false,
        }
    }
}
}

impl<Q> Prompt<Q, String> {
    #[cfg_attr(verus_keep_ghost, verus_spec(ok => ensures ok == self.accepts(*answer)))]
    pub(crate) fn matches(&self, answer: &Prompt<(), &str>) -> bool {
        match self {
            Self::Command => matches!(answer, Prompt::Command),
            Self::Patch => matches!(answer, Prompt::Patch),
            Self::Permissions => matches!(answer, Prompt::Permissions),
            Self::Question(_) => matches!(answer, Prompt::Question(())),
            Self::Mcp(server) => matches!(answer, Prompt::Mcp(name) if server.as_str() == *name),
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(added =>
    requires hash_map_inv(old(book)), obeys_key_model::<K>(),
    ensures
        #![verifier::proof_note("A replay cannot replace a pending reply handle or its question")]
        hash_map_inv(final(book)),
        !added == (exists|k:K| #[trigger] old(book)@.contains_key(k) && key.eq_spec(&k)),
        final(book)@ == if added { old(book)@.insert(key, wait) } else { old(book)@ },
))]
pub(super) fn register<K: Eq + Hash, Q, R>(
    book: &mut HashMap<K, Wait<Q, R>>,
    key: K,
    wait: Wait<Q, R>,
) -> bool {
    let std::collections::hash_map::Entry::Vacant(entry) = book.entry(key) else {
        return false;
    };
    entry.insert(wait);
    true
}

#[cfg_attr(verus_keep_ghost, verus_spec(out =>
    requires hash_map_inv(old(book)), obeys_key_model::<K>(),
    ensures
        #![verifier::proof_note("An answer consumes only its matching prompt; withdrawal removes exactly the named wait")]
        hash_map_inv(final(book)),
        match out {
            Some(wait) => exists|k:K| {
                &&& #[trigger] old(book)@.contains_key(k)
                &&& key.eq_spec(&k)
                &&& wait == old(book)@[k]
                &&& answer is None || wait.prompt.accepts(answer->Some_0)
                &&& final(book)@ == old(book)@.remove(k)
            },
            None => {
                &&& final(book)@ == old(book)@
                &&& forall|k:K| #[trigger] old(book)@.contains_key(k) && key.eq_spec(&k)
                    ==> answer is Some && !old(book)@[k].prompt.accepts(answer->Some_0)
            },
        },
))]
pub(super) fn claim<K: Eq + Hash, Q, R>(
    book: &mut HashMap<K, Wait<Q, R>>,
    key: K,
    answer: Option<Prompt<(), &str>>,
) -> Option<Wait<Q, R>> {
    let std::collections::hash_map::Entry::Occupied(entry) = book.entry(key) else {
        return None;
    };
    match answer {
        Some(answer) if !entry.get().prompt.matches(&answer) => None,
        _ => Some(entry.remove()),
    }
}
