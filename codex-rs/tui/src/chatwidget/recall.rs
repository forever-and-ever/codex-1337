//! Adapt older conversation items to the same draft representation used during replay.

use super::ChatWidget;
use super::HistoryEntry;
use super::UserInput;
use super::realtime;
use super::user_messages::recalled_mentions_display;
use crate::app_server_session::HistoryItem;
use crate::bottom_pane::Prompt;
use crate::prompt_order::PromptAnchor;
use codex_app_server_protocol::ThreadItemPayload;
use std::collections::HashSet;

pub(super) fn recall_entry(items: &[UserInput]) -> HistoryEntry {
    if let Some(input) = realtime::realtime_delegation_input(items) {
        return HistoryEntry::new(realtime::realtime_delegation_display_text(input));
    }
    let (mention_bindings, display) = recalled_mentions_display(items);
    HistoryEntry {
        text: display.editable_reply_text().unwrap_or(display.message),
        text_elements: display.text_elements,
        local_image_paths: display.local_images,
        remote_image_urls: display.remote_image_urls,
        mention_bindings,
        pending_pastes: Vec::new(),
    }
}

impl ChatWidget {
    pub(crate) fn arm_prompt_recall(&mut self, eligible: bool) {
        self.bottom_pane.arm_prompt_recall(eligible);
    }

    pub(crate) fn awaiting_prompt(&self) -> bool {
        self.bottom_pane.awaiting_prompt()
    }

    pub(crate) fn earlier_prompts(
        items: &[HistoryItem],
        hidden: &HashSet<(&str, &str)>,
    ) -> Vec<Prompt> {
        items
            .iter()
            .filter_map(|item| {
                let ThreadItemPayload::UserMessage { content, id, .. } = &item.item.payload else {
                    return None;
                };
                if hidden.contains(&item.key()) {
                    return None;
                }
                Some(recall_entry(content).anchored(Some(PromptAnchor {
                    turn_id: item.turn_id.clone(),
                    item_id: id.clone(),
                })))
            })
            .collect()
    }

    pub(crate) fn admit_earlier_prompts(
        &mut self,
        prompts: Vec<Prompt>,
        hidden: &HashSet<(&str, &str)>,
        focused: bool,
    ) -> bool {
        self.bottom_pane
            .admit_earlier_prompts(prompts.into_iter(), hidden, focused)
    }
}
