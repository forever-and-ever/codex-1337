//! Authorization of an automatic attempt against the live receipts of one account.
use std::collections::HashMap;
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(
    not(verus_keep_ghost),
    derive(Default, serde::Serialize, serde::Deserialize)
)]
pub(super) enum Intent<T> {
    #[cfg_attr(not(verus_keep_ghost), default)]
    Off,
    Armed {
        credit_id: Option<String>,
        expires_at: Option<i64>,
    },
    Attempt(Option<T>),
}

#[cfg(verus_keep_ghost)]
verus! {
pub(super) open spec fn preserve<T>(arm: Intent<T>, id: Option<String>) -> bool {
    match arm {
        Intent::Armed {credit_id: Some(armed), ..} => id is None || (id->Some_0)@ != armed@,
        _ => false,
    }
}
}

// The caller has pruned expired receipts under the writer lock. Only a named,
// expiring credit can be recorded. An unrelated rescue preserves a named arm.
// Record obtains a standard String map from serde and only retains or inserts entries.
#[cfg_attr(verus_keep_ghost, verus_spec(ok =>
    requires vstd::std_specs::hash::hash_map_inv(old(claims)),
    ensures
        vstd::std_specs::hash::hash_map_inv(final(claims)),
        (forall|k: String| #[trigger] old(claims)@.contains_key(k) ==> old(claims)@[k] > now)
            ==> (forall|k: String| #[trigger] final(claims)@.contains_key(k) ==> final(claims)@[k] > now),
        #![verifier::proof_note("Reject exactly expired or previously claimed named credits")]
        !ok == (id is Some && expires_at is Some &&
                (expires_at->Some_0 <= now || exists|k: String|
                    #[trigger] old(claims)@.contains_key(k) && k@ == (id->Some_0)@)),
        *final(intent) == if !ok || preserve(*old(intent), id) { *old(intent) } else { Intent::<T>::Attempt(None) },
        final(claims)@ == if ok && id is Some && expires_at is Some {
            old(claims)@.insert(id->Some_0, expires_at->Some_0)
        } else { old(claims)@ },
))]
#[must_use]
pub(super) fn claim<T>(
    intent: &mut Intent<T>,
    claims: &mut HashMap<String, i64>,
    id: Option<String>,
    expires_at: Option<i64>,
    now: i64,
) -> bool {
    let keep = match (&*intent, &id) {
        (
            Intent::Armed {
                credit_id: Some(armed),
                ..
            },
            Some(key),
        ) => armed != key,
        (
            Intent::Armed {
                credit_id: Some(_), ..
            },
            None,
        ) => true,
        _ => false,
    };
    if let (Some(key), Some(at)) = (id, expires_at) {
        if at <= now || claims.contains_key(&key) {
            return false;
        }
        claims.insert(key, at);
    }
    if !keep {
        *intent = Intent::Attempt(None);
    }
    true
}
