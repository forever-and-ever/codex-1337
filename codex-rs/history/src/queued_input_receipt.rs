#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

/// Links a durable queue disposition to its row and turn.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(
    not(verus_keep_ghost),
    derive(
        serde::Serialize,
        serde::Deserialize,
        Debug,
        Clone,
        PartialEq,
        Eq,
        schemars::JsonSchema
    )
)]
pub struct QueuedInputReceipt {
    pub id: String,
    pub turn_id: String,
}
