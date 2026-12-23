//! Content-bound transcript evidence shared by live admissions and cold replay.

use codex_protocol::items::UserMessageItem;
use codex_protocol::user_input::UserInput;
use sha2::Digest;
use sha2::Sha256;

/// A stamp identifies one readable payload, not every item with the same ID.
/// Its encoding is part of the compaction checkpoint format.
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub struct TranscriptStamp(sha2::digest::Output<Sha256>);

impl TranscriptStamp {
    pub fn new<'a>(parts: impl IntoIterator<Item = &'a str>) -> Self {
        let mut digest = Sha256::new();
        for part in parts {
            // Two adjacent blocks must not match their concatenation.
            digest.update((part.len() as u64).to_le_bytes());
            digest.update(part.as_bytes());
        }
        Self(digest.finalize())
    }

    pub fn message<'a>(role: &'a str, id: &'a str, blocks: impl Iterator<Item = &'a str>) -> Self {
        Self::new(["message", role, id].into_iter().chain(blocks))
    }

    pub fn prompt(user: &UserMessageItem) -> Self {
        Self::message(
            "user",
            user.source_response_item_id.as_deref().unwrap_or_default(),
            user.content.iter().filter_map(|part| match part {
                UserInput::Text { text, .. } => Some(text.as_str()),
                _ => None,
            }),
        )
    }

    pub fn encoded(&self) -> String {
        format!("{:x}", self.0)
    }
}
