//! Provenance travels with the permissions in a thread-owned settings checkpoint.

use schemars::JsonSchema;
use serde::Deserialize;
use serde::Serialize;
use ts_rs::TS;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum PermissionOrigin {
    /// No evidence that the saved settings were inherited.
    #[default]
    Unrecorded,
    Ambient,
    Explicit,
}

impl PermissionOrigin {
    pub fn accepts_launch_defaults(self) -> bool {
        self == Self::Ambient
    }
}
