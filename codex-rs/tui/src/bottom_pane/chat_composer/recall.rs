//! Up at the oldest prompt borrows the transcript pager. Only its requesting draft can advance.

use super::ChatComposer;
use super::ComposerDraft;
use crate::bottom_pane::BottomPane;
use crate::bottom_pane::Prompt;
use std::collections::HashSet;

#[derive(Default)]
pub(super) enum Recall {
    #[default]
    Idle,
    Armed,
    Waiting {
        revision: u64,
        draft: Box<ComposerDraft>,
    },
}

impl ChatComposer {
    pub(super) fn request_earlier_prompt(&mut self) -> bool {
        if !matches!(self.recall, Recall::Armed) || self.is_in_paste_burst() {
            return false;
        }
        self.recall = Recall::Waiting {
            revision: self.text_revision(),
            draft: Box::new(self.snapshot_draft()),
        };
        true
    }

    fn advance_recall(&mut self, waiting: Recall) -> bool {
        let Recall::Waiting {
            revision,
            ref draft,
        } = waiting
        else {
            return false;
        };
        if revision != self.text_revision()
            || !self.draft.input_enabled
            || !self.history_recall_available()
            || self.is_in_paste_burst()
            || self.history_search.is_some()
            || self.draft.textarea.mouse_selection_range().is_some()
            || self.snapshot_draft() != **draft
        {
            return false;
        }
        if let Some(entry) = self.history.navigate_up() {
            self.apply_history_entry(entry);
            return false;
        }
        self.recall = waiting;
        true
    }
}

impl BottomPane {
    pub(crate) fn arm_prompt_recall(&mut self, eligible: bool) {
        self.composer.recall = if eligible {
            Recall::Armed
        } else {
            Recall::Idle
        };
    }

    pub(crate) fn awaiting_prompt(&self) -> bool {
        matches!(self.composer.recall, Recall::Waiting { .. })
    }

    pub(crate) fn admit_earlier_prompts(
        &mut self,
        prompts: impl DoubleEndedIterator<Item = Prompt>,
        hidden: &HashSet<(&str, &str)>,
        focused: bool,
    ) -> bool {
        self.composer.history.prepend_prompts(prompts, hidden);
        let waiting = std::mem::take(&mut self.composer.recall);
        focused && self.no_modal_or_popup_active() && self.composer.advance_recall(waiting)
    }
}
