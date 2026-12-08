//! TELOS(rewind-branches): browsing an alternative never makes it the writable history.
//! Leaf IDs are opaque and scoped to one logical conversation.

use super::SortDirection;
use super::ThreadTurnsListResponse;
use crate::JsonSchema;
use crate::TS;
use serde::Deserialize;
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadBranchHead {
    /// The currently writable history.
    pub leaf_id: String,
    /// Opaque guard for changes since the caller observed this head.
    pub revision: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadBranchAlternative {
    /// An existing continuation through this version.
    pub leaf_id: String,
    pub turn_id: String,
    pub item_id: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadBranchSplit {
    /// The prompt occurrence on the displayed path.
    pub turn_id: String,
    pub item_id: String,
    /// In creation order, including the displayed version.
    pub alternatives: Vec<ThreadBranchAlternative>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadBranchesReadParams {
    pub thread_id: String,
    /// Omit to inspect the checked-out continuation.
    #[ts(optional = nullable)]
    pub leaf_id: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadBranchesReadResponse {
    pub live: ThreadBranchHead,
    pub leaf_id: String,
    /// The leaf of the most recently admitted direct user conversation, not the last checkout.
    pub latest_leaf_id: String,
    /// Only prompts on this leaf with more than one admitted version.
    pub splits: Vec<ThreadBranchSplit>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadBranchesPageParams {
    pub thread_id: String,
    pub leaf_id: String,
    /// Inclusive starting turn; mutually exclusive with a continuation cursor.
    #[ts(optional = nullable)]
    pub anchor_turn_id: Option<String>,
    /// Opaque continuation scoped to this thread and leaf.
    #[ts(optional = nullable)]
    pub cursor: Option<String>,
    #[ts(optional = nullable)]
    pub sort_direction: Option<SortDirection>,
    #[ts(optional = nullable)]
    pub limit: Option<u32>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadBranchesPageResponse {
    #[serde(flatten)]
    pub page: ThreadTurnsListResponse,
    /// Turn → opening user item, only for boundaries on this page eligible for editing.
    #[serde(default)]
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub editable_prompts: Option<BTreeMap<String, String>>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadBranchesCheckoutParams {
    pub thread_id: String,
    pub expected: ThreadBranchHead,
    pub leaf_id: String,
    pub action: ThreadBranchAction,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(tag = "type", rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub enum ThreadBranchAction {
    /// Continue this existing leaf without creating a prompt version.
    Checkout,
    /// Prepare a replacement before the selected turn on this leaf.
    Edit {
        #[serde(rename = "beforeTurnId")]
        #[ts(rename = "beforeTurnId")]
        before_turn_id: String,
        #[serde(rename = "beforeItemId")]
        #[ts(rename = "beforeItemId")]
        before_item_id: String,
    },
}
