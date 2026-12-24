//! A side boundary is scoped to that chat, including in compaction replay.

use codex_context_fragments::ContextualUserFragment;
use codex_context_fragments::SIDE_BOUNDARY_TITLE;
use codex_context_fragments::SideConversationPolicy;
use codex_context_fragments::set_annotated_content;
use codex_context_fragments::to_annotated_content;
use codex_history::ResponseItemEnvelope;
use codex_history::RolloutItem;
use codex_protocol::ThreadId;
use codex_protocol::models::ContentItem;
use codex_protocol::models::ResponseItem;
use codex_protocol::protocol::ThreadSource;

/// The launch pair is local to this side chat. A compaction can retain the
/// user-role half alone, with its original append sequence. Never discard a
/// direct user message, even if the user quoted the entire boundary.
pub fn release_side_context(items: &mut Vec<RolloutItem>) {
    let mut opening = SideBoundary::default();
    let policy = SideConversationPolicy::Attached.instructions(None);
    items.retain_mut(|item| match item {
        RolloutItem::ResponseItem(envelope) => opening.retain(envelope, &policy),
        RolloutItem::Compacted(compacted) => {
            opening.after_policy = false;
            if let Some(replacement) = &mut compacted.replacement_history {
                replacement.retain_mut(|message| opening.retain(message, &policy));
                opening.after_policy = false;
            }
            true
        }
        _ => true,
    });
}

/// Read the child's own opening records. Inherited messages cannot prove
/// the side boundary was installed; a failed setup is not a saved aside.
pub async fn side_checkpoint(
    path: &std::path::Path,
    id: ThreadId,
) -> std::io::Result<Option<(ThreadId, String)>> {
    let mut reader = codex_rollout::open_rollout_line_reader(path).await?;
    let Some(header) = reader.next_line().await? else {
        return Ok(None);
    };
    let RolloutItem::SessionMeta(header) = codex_rollout::parse_rollout_line(&header)?.item else {
        return Ok(None);
    };
    let Some(parent) = header.meta.forked_from_id else {
        return Ok(None);
    };
    if header.meta.id != id
        || !header.meta.attached_thread
        || header.meta.thread_source.as_ref().map(ThreadSource::as_str)
            != Some(ThreadSource::TUI_SIDE_CHAT)
    {
        return Ok(None);
    }
    let mut pair = SideBoundary::default();
    while let Some(line) = reader.next_line().await? {
        let record = codex_rollout::parse_rollout_line(&line)?;
        match record.item {
            RolloutItem::ResponseItem(message) => {
                if matches!(pair.observe(&message.item), Some(OpeningItem::Boundary)) {
                    return Ok(Some((parent, record.timestamp)));
                }
            }
            RolloutItem::EventMsg {
                event: codex_protocol::protocol::EventMsg::TurnStarted(_),
                ..
            } => break,
            _ => {}
        }
    }
    Ok(None)
}

impl crate::CodexThread {
    pub(crate) fn starts_saved_side(
        &self,
        items: &[codex_protocol::turn_input::InjectedResponseItem],
    ) -> bool {
        let [policy, boundary] = items else {
            return false;
        };
        let mut pair = SideBoundary::default();
        matches!(pair.observe(&policy.item), Some(OpeningItem::Policy))
            && matches!(pair.observe(&boundary.item), Some(OpeningItem::Boundary))
            && self.rollout_path().is_some()
            && self
                .startup_metadata()
                .to_session_configured_event()
                .thread_source
                .as_ref()
                .map(ThreadSource::as_str)
                == Some(ThreadSource::TUI_SIDE_CHAT)
    }

    pub(crate) async fn confirm_side_checkpoint(&self) -> std::io::Result<()> {
        if let Some(path) = self.rollout_path()
            && side_checkpoint(&path, self.startup_metadata().thread_id)
                .await?
                .is_some()
        {
            return Ok(());
        }
        Err(std::io::Error::other(
            "the saved side chat boundary was not recorded",
        ))
    }
}

#[derive(Default)]
struct SideBoundary {
    after_policy: bool,
    sequence: Option<u64>,
}

enum OpeningItem {
    Policy,
    Boundary,
}

impl SideBoundary {
    fn observe(&mut self, item: &ResponseItem) -> Option<OpeningItem> {
        let after_policy = std::mem::take(&mut self.after_policy);
        let ResponseItem::Message { role, content, .. } = item else {
            return None;
        };
        let [ContentItem::InputText { text }] = content.as_slice() else {
            return None;
        };
        if role == "developer" && SideConversationPolicy::matches_text(text) {
            self.after_policy = true;
            return Some(OpeningItem::Policy);
        }
        (after_policy && role == "user" && text.lines().next() == Some(SIDE_BOUNDARY_TITLE))
            .then_some(OpeningItem::Boundary)
    }

    fn retain(&mut self, envelope: &mut ResponseItemEnvelope, policy: &str) -> bool {
        let metadata = envelope.metadata.as_ref();
        if metadata.is_some_and(|meta| meta.direct_user_turn.is_some()) {
            self.after_policy = false;
            return true;
        }
        let sequence = metadata.and_then(|meta| meta.history_sequence);
        match self.observe(&envelope.item) {
            Some(OpeningItem::Policy) => return false,
            Some(OpeningItem::Boundary) => {
                self.sequence = sequence;
                return false;
            }
            None => {}
        }
        if sequence.is_some()
            && sequence == self.sequence
            && matches!(&envelope.item, ResponseItem::Message { role, content, .. }
                if role == "user" && matches!(content.as_slice(), [ContentItem::InputText { text }] if text.lines().next() == Some(SIDE_BOUNDARY_TITLE)))
        {
            return false;
        }
        retain_configured_instructions(&mut envelope.item, policy)
    }
}

// Rebuilding initial context after compaction also appends the configured
// policy to the developer bundle. Preserve the operator's own instructions
// and keep all positional annotations aligned when removing that suffix.
fn retain_configured_instructions(item: &mut ResponseItem, policy: &str) -> bool {
    if !matches!(item, ResponseItem::Message { role, content, .. }
        if role == "developer" && content.iter().any(|part| matches!(part,
            ContentItem::InputText { text } if text.ends_with(policy))))
    {
        return true;
    }
    let Some(mut parts) = to_annotated_content(item) else {
        return true;
    };
    parts.retain_mut(|part| {
        if !matches!(
            part.kind().0.as_str(),
            "generic.developer_instructions" | "unknown"
        ) {
            return true;
        }
        let ContentItem::InputText { text } = part.content_mut() else {
            return true;
        };
        if text == policy {
            return false;
        }
        if let Some(original) = text
            .strip_suffix(policy)
            .and_then(|s| s.strip_suffix("\n\n"))
        {
            text.truncate(original.len());
        }
        true
    });
    if parts.is_empty() {
        return false;
    }
    set_annotated_content(item, parts);
    true
}
