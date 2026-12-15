//! A tool's title is a fallback for user settings, never a second vote.
use std::collections::HashMap;
#[cfg(verus_keep_ghost)]
use crate::key_view::key_view;
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_spec(out =>
    requires vstd::std_specs::hash::hash_map_inv(tools),
    ensures
        #![verifier::proof_note("Exact raw-name settings shadow every title, including an explicit disable")]
        match out { Some(value) => Some(*value), None => None } ==
            if key_view(tools).contains_key(name@) { key_view(tools).get(name@) }
            else { match title { Some(t) => key_view(tools).get(t@), None => None } },
))]
pub(super) fn for_tool<'a, T>(
    tools: &'a HashMap<String, T>,
    name: &str,
    title: Option<&str>,
) -> Option<&'a T> {
    #[cfg(verus_keep_ghost)]
    proof! { broadcast use crate::key_view::group_key_view; }
    if let Some(value) = tools.get(name) {
        return Some(value);
    }
    tools.get(title?)
}
