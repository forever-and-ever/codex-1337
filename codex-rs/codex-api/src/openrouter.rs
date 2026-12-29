pub use crate::sse::responses::batch_response_events;
use codex_protocol::EndpointFilter;
use codex_protocol::openrouter::Budget;
use serde::Serialize;

/// Keep the output reservation even when a preset or batch owns routing.
#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
pub struct OpenRouterRouting {
    #[serde(skip_serializing_if = "Option::is_none")]
    provider: Option<Provider>,
    max_output_tokens: i64,
}

#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
struct Provider {
    sort: &'static str,
    #[serde(flatten)]
    filter: EndpointFilter,
}

impl OpenRouterRouting {
    pub fn new(filter: Option<EndpointFilter>, budget: Budget, summary: bool) -> Self {
        Self {
            provider: filter.map(|filter| Provider {
                sort: "exacto",
                filter,
            }),
            // A summary needs less room, including when an overfull turn
            // must be repaired without discarding a single history item.
            max_output_tokens: if summary {
                budget.output.min(16_384)
            } else {
                budget.output
            },
        }
    }

    pub fn filter(&self) -> Option<&EndpointFilter> {
        self.provider.as_ref().map(|p| &p.filter)
    }

    pub fn use_batch_route(&mut self) {
        self.provider = None;
    }
}
