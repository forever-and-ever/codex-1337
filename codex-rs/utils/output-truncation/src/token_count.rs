//! Local measurement only: this must not change the existing truncation policy.

use codex_protocol::models::FunctionCallOutputBody;
use codex_protocol::models::FunctionCallOutputContentItem;
use codex_protocol::step_admission::ArrivalSource;

/// Count model-visible text using the bundled o200k vocabulary. This is an
/// approximation for `OpenAI` and Claude models, not API usage.
pub fn count_o200k_text(text: &str) -> u64 {
    // Text spelling a special token is still ordinary untrusted text.
    tiktoken_rs::o200k_base_singleton().count_ordinary(text) as u64
}

/// Count captured arrival text, independently of a later provider usage report.
/// Legacy summaries and unavailable captures cannot supply a complete estimate.
pub fn count_o200k_arrival(source: &ArrivalSource) -> Option<u64> {
    arrival_cost(source, count_o200k_text)
}

/// Fast local estimate for presentation before a step seal supplies its count.
pub fn estimate_arrival_tokens(source: &ArrivalSource) -> Option<u64> {
    arrival_cost(source, |s| {
        codex_utils_string::estimate_text_tokens(s) as u64
    })
}

fn arrival_cost(source: &ArrivalSource, count: impl Fn(&str) -> u64) -> Option<u64> {
    match source {
        ArrivalSource::Captured { blocks } => Some(match blocks.as_slice() {
            [] => 0,
            [only] => count(only),
            _ => count(&blocks.join("\n")),
        }),
        ArrivalSource::ToolDeclarations { text } => Some(count(text)),
        ArrivalSource::Legacy | ArrivalSource::Unavailable => None,
    }
}

/// Count completed tool output with `count_o200k_text`.
/// Mixed media returns no count rather than presenting a partial total.
pub fn count_o200k_text_tokens(output: &FunctionCallOutputBody) -> Option<u64> {
    match output {
        FunctionCallOutputBody::Text(text) => Some(count_o200k_text(text)),
        FunctionCallOutputBody::ContentItems(items) => {
            items.iter().try_fold(0u64, |total, item| match item {
                FunctionCallOutputContentItem::InputText { text } => {
                    Some(total.saturating_add(count_o200k_text(text)))
                }
                FunctionCallOutputContentItem::InputImage { .. }
                | FunctionCallOutputContentItem::InputAudio { .. }
                | FunctionCallOutputContentItem::EncryptedContent { .. } => None,
            })
        }
    }
}

#[cfg(test)]
#[path = "token_count_tests.rs"]
mod tests;
