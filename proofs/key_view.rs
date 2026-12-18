//! Borrowed string keys for ordinary maps with the default allocator.
//! Include in a proof root as a module. No new axioms or trusted declarations.
#![verus::untrusted]

use core::hash::{BuildHasher, Hash};
use std::collections::HashMap;
use vstd::laws_eq::obeys_view_eq;
use vstd::prelude::*;
use vstd::std_specs::borrow::BorrowSpec;
use vstd::std_specs::cmp::PartialEqSpec;
use vstd::std_specs::hash::{
    builds_valid_hashers, hash_map_contains_key_ensures, hash_map_get_ensures,
    hash_map_insert_ensures, hash_map_inv, hash_map_remove_ensures, obeys_key_model,
};

verus! {

broadcast use {
    vstd::map::group_map_lemmas,
    vstd::set::group_set_lemmas,
    vstd::set::Set::lemma_map_contains,
    vstd::seq::group_seq_axioms,
    vstd::seq_lib::lemma_seq_contains,
    vstd::seq_lib::group_seq_lib_default,
    vstd::std_specs::hash::group_hash_axioms,
    vstd::std_specs::borrow::group_borrow_axioms,
};

pub broadcast proof fn lemma_string_view_eq()
    ensures
        #[trigger] obeys_view_eq::<String>(),
{
    reveal(obeys_view_eq);
}

/// Project the keys of a standard hash map without projecting its values.
/// No wrapper or `View` implementation for `V` is needed. For a map satisfying
/// `hash_map_inv`, `obeys_view_eq` makes this a one-to-one change of keys.
pub open spec fn key_view<K: View + Eq + Hash, V, S>(m: &HashMap<K, V, S>) -> Map<
    K::V,
    V,
> {
    Map::new(
        m@.dom().map(|s: K| s@),
        |key: K::V| m@[choose|s: K| #[trigger] m@.contains_key(s) && s@ == key],
    )
}

pub broadcast proof fn lemma_key_view<K: View + Eq + Hash, V, S>(
    m: &HashMap<K, V, S>,
)
    requires
        hash_map_inv(m),
        obeys_view_eq::<K>(),
    ensures
        (#[trigger] key_view(m)).len() == m@.len(),
        forall|s: K| #[trigger]
            m@.contains_key(s) ==> key_view(m).contains_key(s@) && key_view(m)[s@] == m@[s],
        forall|s: K::V| #[trigger]
            key_view(m).contains_key(s) ==> exists|k: K| #[trigger] m@.contains_key(k) && k@ == s,
{
    reveal(obeys_view_eq);
    broadcast use vstd::set::Set::lemma_map_contains;

    assert(m@.dom().injective_on(|k: K| k@));
    vstd::set_lib::lemma_map_size(m@.dom(), m@.dom().map(|k: K| k@), |k: K| k@);
    assert forall|s: K| #[trigger] m@.contains_key(s) implies key_view(m).contains_key(s@)
        && key_view(m)[s@] == m@[s] by {
        let equal = choose|k: K| #[trigger] m@.contains_key(k) && k@ == s@;
        assert(equal == s);
    }
}

pub broadcast proof fn lemma_insert_view<K: View + Eq + Hash, V, S: BuildHasher>(
    m: &HashMap<K, V, S>,
    next: &HashMap<K, V, S>,
    k: K,
    v: V,
    prev: Option<V>,
)
    requires
        hash_map_inv(m),
        obeys_key_model::<K>(),
        obeys_view_eq::<K>(),
        builds_valid_hashers::<S>(),
        #[trigger] hash_map_insert_ensures(m, next, k, v, prev),
    ensures
        key_view(next) == key_view(m).insert(k@, v),
        prev == key_view(m).get(k@),
{
    reveal(obeys_view_eq);
    lemma_key_view(m);
    lemma_key_view(next);
    let winner = match prev {
        Some(old_v) => choose|s: K|
            {
                &&& #[trigger] m@.contains_key(s)
                &&& k.eq_spec(&s)
                &&& old_v == m@[s]
                &&& next@ == m@.insert(s, v)
            },
        None => k,
    };
    assert(winner@ == k@);
    assert(next@.contains_key(winner));
    vstd::assert_maps_equal!(key_view(next), key_view(m).insert(k@, v), view => {
        if view != k@ {
            if key_view(next).contains_key(view) {
                let s = choose|s: K| #[trigger] next@.contains_key(s) && s@ == view;
                assert(m@.contains_key(s));
            }
            if key_view(m).contains_key(view) {
                let s = choose|s: K| #[trigger] m@.contains_key(s) && s@ == view;
                assert(next@.contains_key(s));
            }
        }
    });
}

pub broadcast proof fn lemma_get_str<V, S: BuildHasher>(
    m: &HashMap<String, V, S>,
    k: &str,
    r: Option<&V>,
)
    requires
        builds_valid_hashers::<S>(),
        hash_map_inv(m),
        #[trigger] hash_map_get_ensures(m, k, r),
    ensures
        match r {
            Some(v) => key_view(m).contains_key(k@) && *v == key_view(m)[k@],
            None => !key_view(m).contains_key(k@),
        },
{
    broadcast use lemma_string_view_eq;

    lemma_key_view(m);
    match r {
        Some(v) => {
            let stored = choose|s: String|
                {
                    &&& #[trigger] m@.contains_key(s)
                    &&& k.eq_spec(<String as BorrowSpec<str>>::borrow_spec(&s))
                    &&& m@[s] == *v
                };
            assert(stored@ == k@);
        },
        None => {
            if key_view(m).contains_key(k@) {
                let s = choose|s: String| #[trigger] m@.contains_key(s) && s@ == k@;
                assert(k.eq_spec(<String as BorrowSpec<str>>::borrow_spec(&s)));
            }
        },
    }
}

pub broadcast proof fn lemma_contains_str<V, S: BuildHasher>(
    m: &HashMap<String, V, S>,
    k: &str,
    found: bool,
)
    requires
        builds_valid_hashers::<S>(),
        hash_map_inv(m),
        #[trigger] hash_map_contains_key_ensures(m, k, found),
    ensures
        found == key_view(m).contains_key(k@),
{
    broadcast use lemma_string_view_eq;

    lemma_key_view(m);
    if key_view(m).contains_key(k@) {
        let s = choose|s: String| #[trigger] m@.contains_key(s) && s@ == k@;
        assert(k.eq_spec(<String as BorrowSpec<str>>::borrow_spec(&s)));
    }
}

pub broadcast proof fn lemma_remove_str<V, S: BuildHasher>(
    m: &HashMap<String, V, S>,
    next: &HashMap<String, V, S>,
    k: &str,
    prev: Option<V>,
)
    requires
        builds_valid_hashers::<S>(),
        hash_map_inv(m),
        #[trigger] hash_map_remove_ensures(m, next, k, prev),
    ensures
        key_view(next) == key_view(m).remove(k@),
        prev == key_view(m).get(k@),
{
    broadcast use lemma_string_view_eq;

    lemma_key_view(m);
    lemma_key_view(next);
    if prev is None && key_view(m).contains_key(k@) {
        let s = choose|s: String| #[trigger] m@.contains_key(s) && s@ == k@;
        assert(k.eq_spec(<String as BorrowSpec<str>>::borrow_spec(&s)));
    }
    vstd::assert_maps_equal!(key_view(next), key_view(m).remove(k@), view => {
        if key_view(next).contains_key(view) {
            let s = choose|s: String| #[trigger] next@.contains_key(s) && s@ == view;
            assert(view != k@);
        }
        if key_view(m).contains_key(view) && view != k@ {
            let s = choose|s: String| #[trigger] m@.contains_key(s) && s@ == view;
            assert(next@.contains_key(s));
        }
    });
}

/// Import locally for owned inserts and borrowed `str` lookups, membership and
/// removal on `HashMap<String, V>`. Requires the ordinary hash map invariant
/// and a valid hasher. The key projection and insert rules also apply to any
/// key type whose view captures equality.
pub broadcast group group_key_view {
    lemma_string_view_eq,
    lemma_key_view,
    lemma_insert_view,
    lemma_get_str,
    lemma_contains_str,
    lemma_remove_str,
}

} // verus!
