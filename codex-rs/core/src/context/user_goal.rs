//! Recognize user-authored restrictions in saved transcripts.
use codex_protocol::models::ContentItem;
use codex_protocol::models::ResponseItem;

pub(crate) struct UserGoalUpdate;

impl UserGoalUpdate {
    pub(crate) const KIND: &str = "user.goal";
    pub(crate) const OMITTED_OBJECTIVE_KIND: &str = "user.goal.omitted";

    pub(crate) fn matches_text(text: &str) -> bool {
        codex_context_fragments::matches_marked_text(
            r#"<codex_internal_context source="user_goal">"#,
            "</codex_internal_context>",
            text,
        )
    }
    /// Reads only a host-annotated goal instruction, never a matching text wrapper alone.
    pub(crate) fn message_text(item: &ResponseItem) -> Option<&str> {
        let ResponseItem::Message {
            role,
            content,
            internal_chat_message_metadata_passthrough: Some(metadata),
            ..
        } = item
        else {
            return None;
        };
        let [kind] = metadata.content_item_kinds.as_deref()? else {
            return None;
        };
        let [ContentItem::InputText { text }] = content.as_slice() else {
            return None;
        };
        (role == "user" && matches!(kind.0.as_str(), Self::KIND | Self::OMITTED_OBJECTIVE_KIND))
            .then_some(text)
    }
}
