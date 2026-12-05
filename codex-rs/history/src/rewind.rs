//! Durable identity of direct user prompts for rewind admission.

use schemars::JsonSchema;
use serde::Deserialize;
use serde::Serialize;

/// Durable identity of the visible prompt that started a direct user turn.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DirectUserTurn {
    pub turn_id: String,
    pub item_id: String,
}
