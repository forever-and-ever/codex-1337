#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(
    not(verus_keep_ghost),
    derive(
        Debug,
        Default,
        serde::Deserialize,
        serde::Serialize,
        PartialEq,
        Eq,
        schemars::JsonSchema,
        ts_rs::TS
    ),
    serde(rename_all = "snake_case")
)]
pub enum PermissionGrantScope {
    #[cfg_attr(not(verus_keep_ghost), default)]
    Turn,
    Session,
}

impl PermissionGrantScope {
    /// A promise to review subsequent commands in this turn cannot secure a session grant.
    #[cfg_attr(verus_keep_ghost, verus_spec(ok =>
        ensures ok == (!(self is Session) || !strict),
    ))]
    pub fn supports_review(self, strict: bool) -> bool {
        !strict || matches!(self, Self::Turn)
    }
}
