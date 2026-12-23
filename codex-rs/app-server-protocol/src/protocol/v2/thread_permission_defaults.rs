//! Launch choices apply only to a chat that still inherits its permissions.

use super::ApprovalsReviewer;
use super::AskForApproval;
use super::SandboxMode;
use crate::JsonSchema;
use crate::TS;
use serde::Deserialize;
use serde::Serialize;

#[derive(Clone, Debug, Default, Deserialize, JsonSchema, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadPermissionDefaults {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub approval_policy: Option<AskForApproval>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub approvals_reviewer: Option<ApprovalsReviewer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub sandbox: Option<SandboxMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub permissions: Option<String>,
}
