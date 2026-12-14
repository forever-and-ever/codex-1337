#[cfg(not(verus_keep_ghost))]
use schemars::JsonSchema;
#[cfg(not(verus_keep_ghost))]
use serde::Deserialize;
#[cfg(not(verus_keep_ghost))]
use serde::Serialize;
#[cfg(not(verus_keep_ghost))]
use ts_rs::TS;
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

/// A restriction captured at thread startup, independent of tool exposure.
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(
    not(verus_keep_ghost),
    derive(Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)
)]
#[cfg_attr(not(verus_keep_ghost), serde(rename_all = "camelCase"))]
#[cfg_attr(not(verus_keep_ghost), ts(rename_all = "camelCase", export_to = "v2/"))]
pub enum ToolPolicyCeiling {
    NoTools,
    /// Permit only native web.run against the search service. No local tools.
    WebSearchOnly,
}

impl ToolPolicyCeiling {
    #[cfg_attr(verus_keep_ghost, verus_spec(ok =>
        ensures
            #![verifier::proof_note("A utility may disclose input only for the exact ceiling it requested")]
            ok == (receipt == Some(self)),
    ))]
    pub fn confirmed_by(self, receipt: Option<Self>) -> bool {
        matches!(
            (self, receipt),
            (Self::NoTools, Some(Self::NoTools)) | (Self::WebSearchOnly, Some(Self::WebSearchOnly))
        )
    }
}
