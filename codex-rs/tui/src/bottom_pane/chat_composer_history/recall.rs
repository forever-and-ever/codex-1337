//! Admit older prompts at the front without moving a live recall or Ctrl+R selection.

use super::ChatComposerHistory;
use super::HistoryEntry;
use super::HistorySearchDirection;
use crate::prompt_order::PromptAnchor;
use std::collections::HashSet;

#[derive(Clone)]
pub(crate) struct Prompt {
    anchor: Option<PromptAnchor>,
    pub(super) entry: HistoryEntry,
}

impl From<HistoryEntry> for Prompt {
    fn from(entry: HistoryEntry) -> Self {
        Self {
            anchor: None,
            entry,
        }
    }
}

impl HistoryEntry {
    pub(crate) fn anchored(self, anchor: Option<PromptAnchor>) -> Prompt {
        Prompt {
            anchor,
            entry: self,
        }
    }

    fn is_empty(&self) -> bool {
        self.text.is_empty()
            && self.text_elements.is_empty()
            && self.local_image_paths.is_empty()
            && self.remote_image_urls.is_empty()
            && self.mention_bindings.is_empty()
            && self.pending_pastes.is_empty()
    }
}

impl ChatComposerHistory {
    pub(crate) fn startup_local_history(&self) -> Vec<HistoryEntry> {
        if self.thread_id.is_some() {
            return Vec::new();
        }
        self.local_history
            .iter()
            .map(|prompt| prompt.entry.clone())
            .collect()
    }

    pub(in crate::bottom_pane) fn record_prompt(&mut self, prompt: Prompt) {
        if prompt.entry.is_empty() {
            return;
        }
        self.reset_navigation();
        // Anchored prompts can still be hidden independently by a preceding review marker.
        if prompt.anchor.is_none()
            && self
                .local_history
                .back()
                .is_some_and(|prev| prev.entry == prompt.entry)
        {
            return;
        }
        self.local_history.push_back(prompt);
    }

    pub(in crate::bottom_pane) fn prepend_prompts(
        &mut self,
        prompts: impl DoubleEndedIterator<Item = Prompt>,
        hidden: &HashSet<(&str, &str)>,
    ) {
        let history = &mut self.local_history;
        let mut removed = Vec::new();
        if !hidden.is_empty() {
            let mut position = 0;
            history.retain(|prompt| {
                let hide = prompt.anchor.as_ref().is_some_and(|anchor| {
                    hidden.contains(&(anchor.turn_id.as_str(), anchor.item_id.as_str()))
                });
                if hide {
                    removed.push(position);
                }
                position += 1;
                !hide
            });
        }
        let before = history.len();
        // Only a prompt page can revisit dialogue occurrences. Equal text
        // at different source positions remains independently recallable.
        let mut pending = prompts.rev().filter(|p| !p.entry.is_empty()).peekable();
        if pending.peek().is_some() {
            let existing = history
                .iter()
                .filter_map(|p| p.anchor.as_ref())
                .collect::<HashSet<_>>();
            let fresh = pending
                .filter(|p| p.anchor.as_ref().is_none_or(|a| !existing.contains(a)))
                .collect::<Vec<_>>();
            for prompt in fresh {
                history.push_front(prompt);
            }
        }
        let added = history.len() - before;
        if added == 0 && removed.is_empty() {
            return;
        }
        let shift = |index| index - removed.partition_point(|&gone| gone < index) + added;
        self.history_cursor = self
            .history_cursor
            .map(shift)
            .filter(|&i| i < history.len());

        // Ctrl+R shares local offsets but may be waiting for a global lookup. Rebase its
        // cached hits without restarting the query or moving persistent offsets.
        if let Some(search) = self.search.as_mut() {
            let relocate = |offset: usize| {
                let base = self.persistent_entry_count;
                let Some(local) = offset.checked_sub(base) else {
                    return Some(offset);
                };
                removed
                    .binary_search(&local)
                    .is_err()
                    .then(|| base + shift(local))
            };
            search.unique_matches.retain_mut(|hit| {
                if let Some(offset) = relocate(hit.offset) {
                    hit.offset = offset;
                    true
                } else {
                    search.seen_texts.remove(&hit.entry.text);
                    false
                }
            });
            search.selected_offset = search.selected_offset.and_then(relocate);
            search.selected_match_index = search.selected_offset.and_then(|offset| {
                search
                    .unique_matches
                    .iter()
                    .position(|hit| hit.offset == offset)
            });
        }
    }

    /// Collapse equal neighbours only after review visibility has been resolved.
    pub(super) fn navigate(&mut self, direction: HistorySearchDirection) -> Option<HistoryEntry> {
        self.search = None;
        let history = &self.local_history;
        let entry = |i| history.get(i).map(|prompt: &Prompt| &prompt.entry);
        let current = self.history_cursor.and_then(entry);
        let index = if direction == HistorySearchDirection::Older {
            (0..self.history_cursor.unwrap_or(history.len()))
                .rev()
                .find(|&i| entry(i) != current)?
        } else {
            let Some(index) =
                (self.history_cursor? + 1..history.len()).find(|&i| entry(i) != current)
            else {
                self.reset_navigation();
                return Some(HistoryEntry::new(String::new()));
            };
            index
        };
        let entry = entry(index)?.clone();
        self.history_cursor = Some(index);
        self.record_recalled_text(entry.text.clone());
        Some(entry)
    }
}
