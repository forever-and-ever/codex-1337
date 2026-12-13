//! Local diagnostic, not cache policy. Compare encoded Guardian requests, not
//! estimates of their lengths. Keep only keyed fingerprints of the last completed
//! request per reviewer. Never emit identifiers, fingerprints or request text.
use super::ModelClient;
use super::is_guardian_reviewer;
use super::prompt_cache::Dispatch;
use crate::responses_metadata::CodexResponsesMetadata;
use crate::responses_metadata::CodexResponsesRequestKind;
use codex_protocol::models::ResponseItem;
use codex_protocol::protocol::TokenUsage;
use serde::Deserialize;
use serde_json::value::RawValue;
use std::hash::BuildHasher;
use std::hash::RandomState;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::time::Instant;

#[derive(Default)]
pub(super) struct Report {
    pub(super) warmth: Option<Dispatch>,
    guardian: Option<Box<Attempt>>,
}

impl From<Option<Dispatch>> for Report {
    fn from(warmth: Option<Dispatch>) -> Self {
        Self {
            warmth,
            guardian: None,
        }
    }
}

#[derive(Default)]
pub(super) struct Reviewer {
    key: RandomState,
    last: Mutex<Option<Completed>>,
}

struct Attempt {
    reviewer: Arc<Reviewer>,
    start: Instant,
    window: u64,
    route: u64,
    wire: Option<Prefix>,
    kinds: Vec<&'static str>,
}

struct Completed {
    started: Instant,
    window: u64,
    route: u64,
    input: i64,
    wire: Prefix,
}

// Deserialize slices from the transport buffer. Do not reconstruct a logical
// prompt from a delta: the provider owns that prefix.
#[derive(Deserialize)]
struct Wire<'a> {
    #[serde(borrow)]
    input: Vec<&'a RawValue>,
    model: &'a RawValue,
    tools: Option<&'a RawValue>,
    text: Option<&'a RawValue>,
    prompt_cache_key: Option<&'a RawValue>,
    previous_response_id: Option<&'a RawValue>,
}

struct Prefix {
    model: u64,
    tools: u64,
    format: u64,
    cache_key: u64,
    items: Vec<u64>,
}

impl Prefix {
    fn read(key: &RandomState, bytes: &[u8]) -> Option<Self> {
        let wire = serde_json::from_slice::<Wire<'_>>(bytes).ok()?;
        if wire.previous_response_id.is_some() {
            return None;
        }
        Some(Self {
            model: key.hash_one(wire.model.get()),
            tools: key.hash_one(wire.tools.map(RawValue::get)),
            format: key.hash_one(wire.text.map(RawValue::get)),
            cache_key: key.hash_one(wire.prompt_cache_key.map(RawValue::get)),
            items: wire
                .input
                .iter()
                .map(|item| key.hash_one(item.get()))
                .collect(),
        })
    }

    fn common_items(&self, next: &Self) -> usize {
        self.items
            .iter()
            .zip(&next.items)
            .take_while(|(a, b)| a == b)
            .count()
    }
}

impl ModelClient {
    pub(super) fn cache_report(
        &self,
        headers: &http::HeaderMap,
        metadata: &CodexResponsesMetadata,
        items: &[ResponseItem],
    ) -> Report {
        if !is_guardian_reviewer(headers)
            || !matches!(metadata.request_kind, Some(CodexResponsesRequestKind::Turn))
            || !tracing::enabled!(target: "codex_guardian_cache", tracing::Level::INFO)
        {
            return Report::default();
        }
        let reviewer = self.state.guardian_prefix.get_or_init(Arc::default);
        let route = (
            self.provider_route_generation(),
            self.responses_session_id(metadata),
        );
        Report {
            warmth: None,
            guardian: Some(Box::new(Attempt {
                reviewer: Arc::clone(reviewer),
                start: Instant::now(),
                window: reviewer.key.hash_one(&metadata.window_id),
                route: reviewer.key.hash_one(route),
                wire: None,
                kinds: items.iter().map(ResponseItem::item_type).collect(),
            })),
        }
    }
}

impl Report {
    pub(super) fn encoded(&mut self, bytes: &[u8]) {
        if let Some(attempt) = self.guardian.as_mut() {
            attempt.wire = Prefix::read(&attempt.reviewer.key, bytes);
        }
    }

    pub(super) fn completed(self, usage: &TokenUsage) {
        if let Some(dispatch) = self.warmth {
            dispatch.completed(usage);
        }
        if let Some(attempt) = self.guardian {
            attempt.completed(usage);
        }
    }
}

impl Attempt {
    fn completed(self, usage: &TokenUsage) {
        let mut last = self
            .reviewer
            .last
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if last.as_ref().is_some_and(|old| old.started >= self.start) {
            return;
        }
        let Some(wire) = self.wire else {
            *last = None;
            return;
        };
        if let Some(old) = last.as_ref() {
            let common = old.wire.common_items(&wire);
            let divergence = if common == old.wire.items.len() {
                "extension"
            } else if common == wire.items.len() {
                "shortened"
            } else {
                self.kinds.get(common).copied().unwrap_or("other")
            };
            tracing::info!(
                target: "codex_guardian_cache", parent: None,
                gap_ms = self.start.duration_since(old.started).as_millis(),
                divergence,
                same_window = old.window == self.window,
                same_client_route = old.route == self.route,
                same_key = old.wire.cache_key == wire.cache_key,
                same_model = old.wire.model == wire.model,
                same_tools = old.wire.tools == wire.tools,
                same_format = old.wire.format == wire.format,
                common_items = common, previous_items = old.wire.items.len(),
                current_items = wire.items.len(), previous_input = old.input,
                input = usage.input_tokens, cached = usage.cached_input_tokens,
                "review prefix"
            );
        }
        *last = Some(Completed {
            started: self.start,
            window: self.window,
            route: self.route,
            input: usage.input_tokens,
            wire,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::Prefix;
    use pretty_assertions::assert_eq;
    use std::hash::RandomState;

    #[test]
    fn equality_uses_the_actual_encoded_blocks_and_never_a_websocket_delta() {
        let key = RandomState::new();
        let first = Prefix::read(
            &key,
            br#"{"model":"m","tools":[],"input":[{"a":1},{"b":2}]}"#,
        )
        .unwrap();
        let next = Prefix::read(
            &key,
            br#"{"model":"m","tools":[],"input":[{"a":1},{"b":3},{}]}"#,
        )
        .unwrap();
        assert_eq!(first.common_items(&next), 1);
        let delta = br#"{"model":"m","previous_response_id":"id","input":[]}"#;
        assert!(Prefix::read(&key, delta).is_none());
    }
}
