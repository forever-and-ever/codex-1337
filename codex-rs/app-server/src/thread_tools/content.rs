//! A normal read is a useful bounded preview. Its content cursor revisits
//! exactly that selection, independently of the cursor for older turns.

use super::DEFAULT_OUTPUT_CHARS;
use super::DEFAULT_READ_TURN_LIMIT;
use super::MAX_OUTPUT_CHARS;
use super::MAX_READ_TURN_LIMIT;
use super::ReadArguments;
use super::render::project_turn;
use super::response::MAX_RESPONSE_BYTES;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use codex_app_server_protocol::TurnsPage;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;
use serde_json::json;
use sha2::Digest;
use sha2::Sha256;

const PREFIX: &str = "content1:";
const INVALID: &str = "Invalid content cursor; restart read_thread without a cursor";

#[derive(Serialize, Deserialize)]
pub(super) struct Selection {
    pub(super) anchor: Option<String>,
    pub(super) limit: u32,
    outputs: Option<usize>,
}

#[derive(Serialize, Deserialize)]
struct Continuation {
    selection: Selection,
    digest: String,
    offset: usize,
}

pub(super) struct ReadPage {
    pub(super) selection: Selection,
    resume: Option<(String, usize)>,
}

impl ReadPage {
    pub(super) fn parse(args: &ReadArguments) -> Result<Self, String> {
        let (selection, resume) =
            if let Some(encoded) = args.cursor.as_deref().and_then(|v| v.strip_prefix(PREFIX)) {
                if encoded.len() > MAX_RESPONSE_BYTES {
                    return Err(INVALID.to_owned());
                }
                let bytes = URL_SAFE_NO_PAD.decode(encoded).map_err(|_| INVALID)?;
                let Continuation {
                    selection,
                    digest,
                    offset,
                } = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
                if args
                    .turn_limit
                    .is_some_and(|limit| limit != selection.limit)
                    || args
                        .include_outputs
                        .is_some_and(|include| include != selection.outputs.is_some())
                    || args
                        .max_output_chars_per_item
                        .is_some_and(|cap| selection.outputs.is_some_and(|prev| prev != cap))
                {
                    return Err(
                        "Use the same selection or just threadId and cursor to continue".to_owned(),
                    );
                }
                (selection, Some((digest, offset)))
            } else {
                let cap = args
                    .max_output_chars_per_item
                    .unwrap_or(DEFAULT_OUTPUT_CHARS);
                let outputs = (args.include_outputs == Some(true)).then_some(cap);
                (
                    Selection {
                        anchor: args.cursor.clone(),
                        limit: args.turn_limit.unwrap_or(DEFAULT_READ_TURN_LIMIT),
                        outputs,
                    },
                    None,
                )
            };
        if !(1..=MAX_READ_TURN_LIMIT).contains(&selection.limit) {
            return Err(format!(
                "turnLimit must be between 1 and {MAX_READ_TURN_LIMIT}"
            ));
        }
        if selection
            .outputs
            .into_iter()
            .chain(args.max_output_chars_per_item)
            .any(|cap| cap > MAX_OUTPUT_CHARS)
        {
            return Err(format!(
                "maxOutputCharsPerItem must not exceed {MAX_OUTPUT_CHARS}"
            ));
        }
        Ok(Self { selection, resume })
    }

    pub(super) fn render(mut self, thread: Value, page: &TurnsPage) -> Result<Value, String> {
        let outputs = self.selection.outputs;
        let project = |complete| {
            page.data
                .iter()
                .map(|turn| project_turn(turn, outputs, complete))
                .collect::<Vec<_>>()
        };
        let mut result = json!({
            "schemaVersion": 1,
            "page": {"order":"newest_first", "limit":self.selection.limit,
                "hasMore": page.next_cursor.is_some(), "nextCursor":page.next_cursor}
        });
        let mut needs_full_outputs = false;
        if self.resume.is_none() {
            result["thread"] = thread;
            result["turns"] = Value::Array(project(false));
            needs_full_outputs = result["turns"]
                .as_array()
                .is_some_and(|turns| turns.iter().any(|turn| turn["truncated"] == true));
            if !needs_full_outputs && result.to_string().len() <= MAX_RESPONSE_BYTES {
                return Ok(result);
            }
            // The reverse cursor includes the first turn. Newer arrivals should
            // not move the selected window between successive content reads.
            if page.backwards_cursor.is_some() {
                self.selection.anchor.clone_from(&page.backwards_cursor);
            }
        } else {
            result["thread"] = json!({"id": thread["id"]});
        }
        let turns = if self.resume.is_some() || needs_full_outputs {
            serde_json::to_string(&project(true))
        } else {
            serde_json::to_string(&result["turns"])
        }
        .map_err(|e| e.to_string())?;
        let mut hash = Sha256::new();
        hash.update(result["thread"]["id"].to_string().as_bytes());
        hash.update(turns.as_bytes());
        let digest = URL_SAFE_NO_PAD.encode(hash.finalize());
        let mut continuation = Continuation {
            selection: self.selection,
            digest,
            offset: 0,
        };
        let Some((expected, offset)) = self.resume else {
            result["page"]["contentCursor"] = json!(continuation.encode()?);
            result["truncated"] = json!(true);
            return Ok(result);
        };
        if expected != continuation.digest {
            return Err(
                "Selected turns changed; restart read_thread instead of joining different versions"
                    .to_owned(),
            );
        }
        let rest = turns
            .get(offset..)
            .filter(|s| !s.is_empty())
            .ok_or(INVALID)?;
        result["turnsJson"] = json!("");
        result["page"]["contentCursor"] = Value::Null;
        // A JSON document contains no literal control bytes. Only quotes and
        // backslashes need a second escape inside the tool's string field.
        let envelope = result.to_string().len();
        let mut end = chunk_end(rest, MAX_RESPONSE_BYTES.saturating_sub(envelope));
        if end != rest.len() {
            continuation.offset = offset + end;
            result["page"]["contentCursor"] = json!(continuation.encode()?);
            let available = MAX_RESPONSE_BYTES.saturating_sub(result.to_string().len());
            end = chunk_end(rest, available);
            if end == 0 {
                return Err("Content cursor leaves no room for text; reduce turnLimit".to_owned());
            }
            continuation.offset = offset + end;
            result["page"]["contentCursor"] = json!(continuation.encode()?);
        }
        result["turnsJson"] = Value::String(rest[..end].to_owned());
        Ok(result)
    }
}

impl Continuation {
    fn encode(&self) -> Result<String, String> {
        let bytes = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        Ok(format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes)))
    }
}

fn chunk_end(text: &str, mut available: usize) -> usize {
    for (index, byte) in text.bytes().enumerate() {
        let size = if matches!(byte, b'\\' | b'"') { 2 } else { 1 };
        if available < size {
            return text.floor_char_boundary(index);
        }
        available -= size;
    }
    text.len()
}
