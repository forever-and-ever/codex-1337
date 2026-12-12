//! Wire contracts for prompt-cache estimates.

use crate::JsonSchema;
use crate::TS;
use serde::Deserialize;
use serde::Serialize;

/// Whether the thread's provider prompt cache is confidently warm.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, JsonSchema, TS)]
#[serde(tag = "type", rename_all = "camelCase")]
#[ts(tag = "type", rename_all = "camelCase", export_to = "v2/")]
pub enum PromptCacheEstimate {
    /// Observed cache usage with established retention; clients treat it as cold from
    /// `expiresAt` on.
    Warm {
        #[serde(rename = "expiresAt")]
        #[ts(rename = "expiresAt", type = "number")]
        expires_at: i64,
    },
    /// Not confidently warm, including absent evidence or unestablished retention.
    /// This is not a claim that the provider evicted its cache.
    #[serde(alias = "unknown")]
    Cold,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadPromptCacheUpdatedNotification {
    pub thread_id: String,
    pub estimate: PromptCacheEstimate,
}

/// A request that was expected to read the cache rewrote its prefix instead.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadPromptCacheMissedNotification {
    pub thread_id: String,
    #[ts(type = "number")]
    pub rewritten_tokens: i64,
}
