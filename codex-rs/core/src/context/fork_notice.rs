use super::ContextualUserFragment;
use codex_protocol::models::ContentItem;
use codex_protocol::models::ContentItemKind;
use codex_protocol::models::ResponseItem;
use codex_protocol::models::input_text;

pub(crate) struct ForkNotice(pub(crate) Option<String>);

impl ForkNotice {
    const KIND: &str = "thread.fork";

    pub(crate) fn is_notice(item: &ResponseItem) -> bool {
        matches!(item, ResponseItem::Message {
            internal_chat_message_metadata_passthrough: Some(metadata), ..
        } if matches!(metadata.content_item_kinds.as_deref(), Some([kind]) if kind.0 == Self::KIND))
    }
}

impl ContextualUserFragment for ForkNotice {
    fn role(&self) -> &'static str {
        "user"
    }

    fn content_kind(&self) -> ContentItemKind {
        ContentItemKind(Self::KIND.to_owned())
    }

    fn markers(&self) -> (&'static str, &'static str) {
        Self::type_markers()
    }

    fn type_markers() -> (&'static str, &'static str) {
        ("<fork_context>", "</fork_context>")
    }

    fn body(&self) -> ContentItem {
        let mut text = String::from(
            "\nThis conversation was forked here. The original work stays in a separate thread. Expect new instructions.\n",
        );
        if let Some(reason) = self.0.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            text.push_str("The user's reason for the fork: ");
            text.push_str(reason);
            text.push('\n');
        }
        input_text(text)
    }
}
