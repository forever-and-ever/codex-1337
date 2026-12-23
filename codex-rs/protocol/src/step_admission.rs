//! What each model request admitted into its context, a human-only record that is never
//! model input.
//!
//! A step is one main-model request and its response. The next request's provider-reported
//! input, less this request's input and the response's own re-sent output, is what the step's
//! results and the arrivals after them added. Counts are gross: tokens that later leave the
//! context, such as dropped earlier thinking, are reported where they leave.
//!
//! Announce uncovered input at dispatch, whether or not the step has a bill.

#![expect(
    unused_qualifications,
    reason = "A derive-generated variant field reference has no qualified source segments and rustc suggests an empty removal span"
)]

use schemars::JsonSchema;
use serde::Deserialize;
use serde::Serialize;
use ts_rs::TS;

/// One request's bill: what it read, what its response produced and what its step admitted.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct StepAdmissionItem {
    pub id: String,
    pub response_id: String,
    /// The Preamble opened by this request, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub preamble_id: Option<String>,
    #[ts(type = "number")]
    pub completed_at_ms: i64,
    /// Provider-reported input the request read, cached or not.
    #[ts(type = "number")]
    pub read_tokens: u64,
    /// Provider-reported reasoning, when the provider breaks it out of the output.
    #[ts(type = "number | null")]
    pub thinking_tokens: Option<u64>,
    /// Provider-reported output, less any reported reasoning.
    #[ts(type = "number")]
    pub output_tokens: u64,
    /// The calls the response made, in order; the step admits their results.
    pub call_ids: Vec<String>,
    /// The assistant messages the response produced, in order. Absent from records written
    /// before messages were tracked.
    #[serde(default)]
    pub message_ids: Vec<String>,
    pub admission: Admission,
}

/// The step's admission, known once the next request completes.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, TS, JsonSchema)]
#[serde(tag = "state", rename_all = "camelCase")]
#[ts(tag = "state", rename_all = "camelCase", export_to = "v2/")]
pub enum Admission {
    /// The next request has not completed.
    Pending,
    /// The context was rewritten or the model changed before the next request completed.
    Severed,
    Sealed(SealedAdmission),
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct SealedAdmission {
    /// The step's own results, with the framing of its items.
    #[ts(type = "number")]
    pub self_tokens: u64,
    /// Context written after the step's results by neither the step nor its model.
    pub arrivals: Vec<Arrival>,
    /// Tokens that left the context during the step.
    #[ts(type = "number")]
    pub released_tokens: u64,
    pub precision: AdmissionPrecision,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase", export_to = "v2/")]
pub enum AdmissionPrecision {
    /// The provider's delta alone measured every share.
    Exact,
    /// Local o200k counts split the provider's delta among the shares.
    Apportioned,
    /// The delta fell short of the local counts: the shares are local estimates and the
    /// shortfall left the context.
    Disturbed,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct Arrival {
    /// The id of the [`ArrivalItem`] that announced it.
    pub id: String,
    pub kind: ArrivalKind,
    pub label: String,
    #[ts(type = "number")]
    pub tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub enum ArrivalSide {
    Before,
    After,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
/// Human placement relative to the nearest actual user in the sampled prompt.
/// This is a relation, not a globally comparable sampling index or timestamp.
pub struct ArrivalPlacement {
    pub user_response_item_id: crate::ResponseItemId,
    pub side: ArrivalSide,
}

/// Context disclosed at request preparation, outside the ordinary conversation items.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ArrivalItem {
    pub id: String,
    /// The preceding response ID, or a standalone context ID when no step owns this arrival.
    pub response_id: String,
    /// When the client prepared the input, not proof of delivery.
    #[ts(type = "number")]
    pub announced_at_ms: i64,
    pub kind: ArrivalKind,
    pub label: String,
    /// Legacy flattened text, without captured block boundaries or provenance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default)]
    #[ts(optional, as = "Option<_>")]
    pub source: ArrivalSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub placement: Option<ArrivalPlacement>,
}

/// Exact readable text blocks, a client declaration representation, or unavailable evidence.
#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize, Serialize, TS, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(tag = "kind", rename_all = "camelCase", export_to = "v2/")]
pub enum ArrivalSource {
    /// Older records retain only the unclassified, potentially flattened `text` field.
    #[default]
    Legacy,
    Captured {
        blocks: Vec<String>,
    },
    ToolDeclarations {
        text: String,
    },
    /// No readable capture is available. This does not identify why it is unavailable.
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase", export_to = "v2/")]
pub enum ArrivalKind {
    /// Context the harness wrote: world-state updates, interrupt markers, receipts, reminders.
    Injection,
    /// A message from another agent.
    InterAgent,
    /// User input, steered into a running turn or starting the next one.
    User,
}
