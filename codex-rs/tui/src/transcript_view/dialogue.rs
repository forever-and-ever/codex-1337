//! The dialogue is the user's prompts and the agent's replies; everything else a turn shows is
//! its work, which dialogue mode hides from the compact transcript. A final answer is a reply,
//! and so is any message no final answer follows before the next prompt: what a running,
//! interrupted or steered turn has said stands until an answer supersedes it.
//! Completion evidence is independent of rendering: a prepared answer may arrive later.
mod pages;
pub(crate) use pages::Extension;
mod visibility;
pub(super) use visibility::Mark;

use std::collections::HashSet;
use std::sync::Arc;

use codex_app_server_protocol::ThreadItemPayload;
use codex_app_server_protocol::Turn;
use codex_app_server_protocol::TurnStatus;
use codex_protocol::models::MessagePhase;

use super::TranscriptView;
use crate::history_cell::AgentMarkdownCell;
use crate::history_cell::HistoryCell;
use crate::history_cell::HistoryRenderMode;
use crate::history_cell::UserHistoryCell;

pub(crate) fn final_response(turn: &Turn) -> Option<&str> {
    final_in(turn, turn.items.iter())
}

pub(crate) fn final_in<'a>(
    turn: &Turn,
    items: impl DoubleEndedIterator<Item = &'a codex_app_server_protocol::ThreadItem>,
) -> Option<&'a str> {
    (turn.status == TurnStatus::Completed).then_some(())?;
    items.rev().find_map(|item| match &item.payload {
        ThreadItemPayload::AgentMessage {
            id,
            phase: Some(MessagePhase::FinalAnswer) | None,
            ..
        } => Some(id.as_str()),
        _ => None,
    })
}

/// What the compact transcript shows of each turn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Lens {
    #[default]
    Work,
    Dialogue,
    PromptSelection,
}

#[derive(Default)]
pub(super) struct Dialogue {
    answers: HashSet<String>,
}

impl Dialogue {
    /// Whether this is a final answer, which supersedes the messages before it.
    pub(super) fn closes(&self, cell: &dyn HistoryCell) -> bool {
        cell.as_any()
            .downcast_ref::<AgentMarkdownCell>()
            .and_then(|reply| reply.item_id.as_ref())
            .is_some_and(|id| self.answers.contains(id))
    }

    /// Which cells the lens keeps: prompts, final answers, and the messages no final answer
    /// follows before the next prompt.
    pub(super) fn keeps(&self, cells: &[Arc<dyn HistoryCell>]) -> Vec<Mark> {
        let mut marks = cells
            .iter()
            .map(|cell| {
                let any = cell.as_any();
                if any.is::<UserHistoryCell>()
                    || crate::history_cell::RequestUserInputResultCell::in_cell(cell.as_ref())
                        .is_some()
                {
                    Mark::Boundary
                } else if any.is::<crate::history_cell::FarmReceipt>()
                    || any
                        .downcast_ref::<crate::history_cell::NotificationCell>()
                        .is_some_and(crate::history_cell::NotificationCell::is_receipt)
                {
                    Mark::Receipt
                } else if self.closes(cell.as_ref()) {
                    Mark::Answer
                } else if any.is::<AgentMarkdownCell>() {
                    Mark::Speech
                } else {
                    Mark::Work
                }
            })
            .collect::<Vec<_>>();
        visibility::project(&mut marks, false);
        marks
    }
}

impl TranscriptView {
    pub(crate) fn record_final_response(&mut self, id: String) {
        if self.dialogue.answers.insert(id) {
            self.feed.invalidate();
            self.cache.clear();
        }
    }

    /// Whether the lens hides the work; detailed and raw presentations show all of it.
    pub(crate) fn dialogue_only(&self) -> bool {
        self.lens != Lens::Work && !self.detailed && self.mode == HistoryRenderMode::Rich
    }

    pub(crate) fn toggle_lens(&mut self, cells: &[Arc<dyn HistoryCell>]) {
        let lens = match self.lens {
            Lens::Work => Lens::Dialogue,
            Lens::Dialogue | Lens::PromptSelection => Lens::Work,
        };
        self.set_lens(cells, lens);
    }

    pub(crate) fn branch_preview(&self) -> Self {
        let mut preview = Self::default();
        preview
            .disclosure
            .expanded
            .clone_from(&self.disclosure.expanded);
        preview
    }

    /// Leaving the picker keeps dialogue mode, without changing the reader's own folds.
    pub(crate) fn set_prompt_selection(&mut self, cells: &[Arc<dyn HistoryCell>], selecting: bool) {
        if selecting {
            self.set_presentation(false, HistoryRenderMode::Rich);
            self.set_lens(cells, Lens::PromptSelection);
        } else if self.lens == Lens::PromptSelection {
            self.set_lens(cells, Lens::Dialogue);
        }
    }

    pub(super) fn set_lens(&mut self, cells: &[Arc<dyn HistoryCell>], lens: Lens) {
        if self.lens == lens {
            return;
        }
        self.end_selection(cells);
        if self.lens == Lens::PromptSelection || lens == Lens::PromptSelection {
            self.release_live_reading();
        }
        self.lens = lens;
        self.cache.clear();
        self.suppressed_prompt_header = None;
        self.live_key = None;
        self.live_separated = None;
    }

    /// Whether the lens hides this entry. `/status` is an inspection the lens keeps.
    pub(super) fn eclipsed(&self, index: usize) -> bool {
        self.dialogue_only()
            && !self
                .feed
                .in_dialogue(self.feed.response_owner(index).unwrap_or(index))
    }
}
