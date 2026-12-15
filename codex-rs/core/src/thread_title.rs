//! Model contract and text projections for generated thread titles.
use pulldown_cmark::Event;
use pulldown_cmark::Parser;
use pulldown_cmark::TagEnd;
use serde::Deserialize;
use serde_json::Value;
use serde_json::json;

// TELOS(server-owned-titles): follow the pin shared with rename suggestions in
// upstream's tui/src/app/thread_title.rs, not the newest catalog generation.
pub const THREAD_TITLE_MODEL: &str = "gpt-5.6-luna";
const THREAD_TITLE_MAX_CHARS: usize = 36;
const EXCERPT_INPUT_CHARS: usize = 2_000;
pub const THREAD_TITLE_PROMPT_MAX_BYTES: usize = 960;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GeneratedThreadTitle {
    title: String,
}

/// Constrain generated metadata to one nonempty title within the display limit.
pub fn thread_title_output_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "title": {
                "type": "string",
                "minLength": 1,
                "maxLength": THREAD_TITLE_MAX_CHARS,
            },
        },
        "required": ["title"],
        "additionalProperties": false,
    })
}

fn thread_title_instructions() -> String {
    format!(
        "Generate a concise, single-line task title of at most \
  {THREAD_TITLE_MAX_CHARS} characters and under five words where possible. \
  Start with an imperative verb. Capitalize only the first word unless the \
  user's language, proper nouns, acronyms, or code terms require otherwise. \
  Preserve ticket references exactly. Write in the user's language. \
  Do not use quotes, markdown, or trailing punctuation. \
  Do not answer the request."
    )
}

/// Derive a single-line excerpt from the first message.
pub fn fallback_thread_title(message: &str) -> Option<String> {
    const MAX_CHARS: usize = 60;
    let excerpt: String = message.trim().chars().take(EXCERPT_INPUT_CHARS).collect();
    let mut text = String::new();
    for event in Parser::new(&excerpt) {
        match event {
            Event::Text(value) | Event::Code(value) => text.push_str(&value),
            Event::SoftBreak
            | Event::HardBreak
            | Event::Rule
            | Event::End(
                TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::Item | TagEnd::CodeBlock,
            ) => text.push(' '),
            _ => {}
        }
    }
    let mut title = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = title.char_indices().skip(MAX_CHARS - 1);
    if let Some((end, _)) = chars.next()
        && chars.next().is_some()
    {
        title.truncate(title[..end].trim_end().len());
        title.push('…');
    }
    (!title.is_empty()).then_some(title)
}

pub fn thread_title_prompt(user_message: &str) -> String {
    title_prompt(&thread_title_instructions(), user_message)
}

pub(crate) fn farm_title_prompt(user_message: &str) -> String {
    title_prompt(
        "Name the task in a few short English words. Describe the requested work; do not answer it.",
        user_message,
    )
}

fn title_prompt(instructions: &str, user_message: &str) -> String {
    let prefix = format!("{instructions}\n\nUser prompt:\n");
    let remaining_bytes = THREAD_TITLE_PROMPT_MAX_BYTES.saturating_sub(prefix.len());
    let user_message = user_message
        .trim()
        .char_indices()
        .take_while(|(index, character)| index + character.len_utf8() <= remaining_bytes)
        .map(|(_, character)| character)
        .collect::<String>();

    format!("{prefix}{user_message}")
}

pub fn thread_title_text<'a>(parts: impl IntoIterator<Item = &'a str>) -> Option<String> {
    // Neither the excerpt nor the model prompt can use a larger suffix. Do not
    // keep a multi-megabyte paste alive for the duration of a metadata call.
    let text: String = parts
        .into_iter()
        .flat_map(|part| {
            std::iter::once(' ').chain(extract_prompt_request_with_offset(part).0.chars())
        })
        .skip_while(|c| c.is_whitespace())
        .take(EXCERPT_INPUT_CHARS)
        .collect();
    (!text.is_empty()).then_some(text)
}

// Other clients serialize context before this delimiter; replay still displays only the request.
pub fn extract_prompt_request_with_offset(message: &str) -> (&str, usize) {
    const REQUEST_BEGIN: &str = "## My request for Codex:";
    let Some((before_request, request)) = message.rsplit_once(REQUEST_BEGIN) else {
        return (message, 0);
    };
    let request_start = before_request.len() + REQUEST_BEGIN.len();
    let leading_trimmed_len = request.len() - request.trim_start().len();
    (request.trim(), request_start + leading_trimmed_len)
}

/// Bound the entire suggestion prompt while preserving complete Unicode characters.
pub fn recent_conversation_thread_title_prompt(conversation: &str) -> String {
    let instructions = thread_title_instructions();
    let prefix = format!(
        "{instructions}\n\
Prioritize the current task and latest substantive user request.\n\n\
Recent conversation messages:\n"
    );
    let conversation = conversation.trim();
    let remaining_bytes = THREAD_TITLE_PROMPT_MAX_BYTES.saturating_sub(prefix.len());
    let mut start = conversation.len().saturating_sub(remaining_bytes);
    while !conversation.is_char_boundary(start) {
        start += 1;
    }
    let conversation = &conversation[start..];

    format!("{prefix}{conversation}")
}

/// Normalize a generated title and truncate it without splitting Unicode characters.
pub fn parse_thread_title(response: &str) -> Option<String> {
    if !response.trim_start().starts_with('{') {
        return None;
    }

    let title = serde_json::from_str::<GeneratedThreadTitle>(response)
        .ok()?
        .title;

    let normalized = title
        .trim()
        .trim_matches(|character| matches!(character, '"' | '\'' | '`' | '“' | '”' | '‘' | '’'))
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_end_matches(['.', '?', '!'])
        .trim_end()
        .to_string();

    if normalized.is_empty() {
        return None;
    }

    Some(normalized.chars().take(THREAD_TITLE_MAX_CHARS).collect())
}

#[cfg(test)]
#[path = "thread_title_tests.rs"]
mod tests;
