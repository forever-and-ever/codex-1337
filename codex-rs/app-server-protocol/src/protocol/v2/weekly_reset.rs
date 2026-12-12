//! A single, explicitly authorized reset for a saved `ChatGPT` account.
use super::RateLimitResetCredit;
use super::RateLimitResetCreditStatus;
use super::RateLimitResetCreditsSummary;
use super::RateLimitResetType;
use super::ResetCreditConfirmation;
use crate::JsonSchema;
use crate::TS;
use serde::Deserialize;
use serde::Serialize;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, JsonSchema, TS)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
#[ts(export_to = "v2/")]
pub enum SetWeeklyResetParams {
    Arm {
        confirmation: ResetCreditConfirmation,
        credit_id: Option<String>,
        revision: u32,
    },
    Cancel {
        account_id: String,
        revision: u32,
    },
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct WeeklyResetUpdate {
    pub reset: WeeklyReset,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct WeeklyReset {
    /// Saved login selector, not the workspace ID in the usage payload.
    pub account_id: String,
    pub revision: u32,
    pub state: WeeklyResetState,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub enum WeeklyResetState {
    Off,
    Armed,
    Redeemed,
    Unavailable,
    NothingToReset,
    /// A submitted attempt with no confirmed result must never be repeated.
    Unconfirmed,
}

impl RateLimitResetCreditsSummary {
    /// Automatic redemption must never guess at an opaque or unsupported credit.
    pub fn redeemable_resets(&self, now: i64) -> Vec<&RateLimitResetCredit> {
        let mut credits = self
            .credits
            .iter()
            .flatten()
            .filter(|credit| {
                !credit.id.is_empty()
                    && credit.status == RateLimitResetCreditStatus::Available
                    && credit.reset_type == RateLimitResetType::CodexRateLimits
                    && credit.expires_at.is_none_or(|at| at > now)
            })
            .collect::<Vec<_>>();
        credits.sort_by_key(|credit| credit.expires_at.unwrap_or(i64::MAX));
        credits.truncate(usize::try_from(self.available_count).unwrap_or_default());
        credits
    }
}
