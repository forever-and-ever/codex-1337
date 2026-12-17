use super::NewThreadAccountParams;
use crate::JsonSchema;
use crate::TS;
use serde::Deserialize;
use serde::Serialize;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct WeeklyReserveParams {
    pub thread_id: Option<String>,
    pub new_thread: Option<NewThreadAccountParams>,
    /// Refuse a stale account selection instead of changing the new login.
    pub expected_account_id: Option<String>,
    /// Omit to inspect. Zero disables the reserve.
    pub percent: Option<u8>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct WeeklyReserveResponse {
    pub percent: u8,
}

/// Refresh the displayed account. The notification carries no other login's settings.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[ts(export_to = "v2/")]
pub struct WeeklyReserveChangedNotification {}
