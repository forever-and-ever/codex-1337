//! A reversible extension of the displayed transcript. The event store retains
//! the contiguous, replayable suffix. Only this view owns the sparse prefix.
use super::super::Anchor;
use super::super::EntryKey;
use super::super::Position;
use super::HistoryCell;
use super::TranscriptView;
use super::Turn;
use crate::app_server_session::history_job::PageAdvance;
use crate::app_server_session::history_job::PageTicket;
use crate::history_cell::AgentMarkdownCell;
use crate::history_cell::RequestUserInputResultCell;
use crate::history_cell::ThoughtCell;
use crate::history_cell::UserHistoryCell;
use crate::prompt_order::PromptAnchor;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;
use std::sync::Weak;

#[derive(Default)]
pub(crate) enum Extension {
    #[default]
    Tail,
    /// A peer predating the dialogue cursor.
    FullOnly,
    Dialogue(Box<Prefix>),
    Joining(Seek),
}

pub(crate) struct Prefix {
    turns: Arc<Vec<Turn>>,
    edge: PageAdvance,
    tail: Weak<Vec<Turn>>,
    // Revisions, regrouping and review suppression can move or remove cells.
    // Keep their allocation identities alive, not their payloads.
    members: HashMap<EntryKey, Weak<dyn HistoryCell>>,
}

pub(crate) struct Seek {
    cell: Arc<dyn HistoryCell>,
    position: Anchor,
    newer: usize,
}

#[derive(PartialEq, Eq)]
enum Source<'a> {
    Prompt(&'a PromptAnchor),
    Message(&'a str),
    Exchange(&'a str),
    Thought(&'a str),
}

impl<'a> Source<'a> {
    fn of(cell: &'a dyn HistoryCell) -> Option<Self> {
        let any = cell.as_any();
        if let Some(user) = any.downcast_ref::<UserHistoryCell>() {
            return user.prompt_anchor().map(Self::Prompt);
        }
        if let Some(message) = any.downcast_ref::<AgentMarkdownCell>() {
            return message.item_id.as_deref().map(Self::Message);
        }
        if let Some(thought) = any.downcast_ref::<ThoughtCell>() {
            return Some(Self::Thought(&thought.id));
        }
        // Output can arrive a page before the question capture.
        RequestUserInputResultCell::in_cell(cell)
            .and_then(|result| result.call_id.as_deref())
            .or_else(|| RequestUserInputResultCell::output_id(cell))
            .map(Self::Exchange)
    }
}

impl Extension {
    pub(crate) fn can_read(&self) -> bool {
        matches!(self, Self::Tail | Self::Dialogue(_))
    }

    pub(crate) fn has_older(&self) -> Option<bool> {
        match self {
            Self::Dialogue(p) => Some(p.edge.has_candidates()),
            _ => None,
        }
    }

    pub(crate) fn read(&self) -> (Arc<Vec<Turn>>, Option<PageAdvance>) {
        match self {
            Self::Dialogue(p) => (Arc::clone(&p.turns), Some(p.edge.clone())),
            _ => Default::default(),
        }
    }

    /// The first receipt binds this projection to its physical tail. Each
    /// continuation must present both that tail and the last accepted edge.
    pub(crate) fn advance(
        &mut self,
        ticket: Option<&PageTicket>,
        edge: PageAdvance,
        tail: Weak<Vec<Turn>>,
    ) -> Option<&mut Arc<Vec<Turn>>> {
        match self {
            Self::Tail if ticket.is_none() => {
                *self = Self::Dialogue(Box::new(Prefix {
                    turns: Arc::default(),
                    edge,
                    tail,
                    members: HashMap::new(),
                }));
            }
            Self::Dialogue(p)
                if p.tail.ptr_eq(&tail) && ticket.is_some_and(|t| t.matches(&p.edge.ticket())) =>
            {
                p.edge = edge;
            }
            _ => return None,
        }
        let Self::Dialogue(p) = self else { return None };
        Some(&mut p.turns)
    }

    pub(crate) fn prepend(&mut self, cells: &[Arc<dyn HistoryCell>]) {
        if let Self::Dialogue(p) = self {
            p.members.extend(
                cells
                    .iter()
                    .map(|cell| (EntryKey::cell(cell), Arc::downgrade(cell))),
            );
        }
    }

    pub(crate) fn revise(
        &mut self,
        previous: &[Arc<dyn HistoryCell>],
        cell: &Arc<dyn HistoryCell>,
    ) {
        if let Self::Dialogue(p) = self
            && previous
                .iter()
                .all(|old| p.members.contains_key(&EntryKey::cell(old)))
        {
            self.prepend(std::slice::from_ref(cell));
        }
    }

    pub(crate) fn cancel_seek(&mut self) {
        if self.seeking() {
            *self = Self::Tail;
        }
    }

    pub(crate) fn seeking(&self) -> bool {
        matches!(self, Self::Joining(_))
    }
}

impl TranscriptView {
    pub(crate) fn wants_dialogue_history(&self) -> bool {
        self.dialogue_only() && !self.search.is_active() && self.extension.can_read()
    }

    pub(crate) fn holding_dialogue(&self) -> bool {
        self.extension.seeking() && self.held_reading.is_some() && !self.search.is_active()
    }

    pub(crate) fn stale_dialogue(&self) -> bool {
        matches!(&self.extension, Extension::Dialogue(p) if p.tail.strong_count() == 0)
    }

    /// Rejoin at the original physical edge. No replay or replacement of the
    /// live suffix. A reader in the prefix names an occurrence, not a row.
    pub(crate) fn withdraw_dialogue(
        &mut self,
        cells: &[Arc<dyn HistoryCell>],
    ) -> Vec<Range<usize>> {
        let Extension::Dialogue(prefix) = &self.extension else {
            return Vec::new();
        };
        let owned =
            |cell: &Arc<dyn HistoryCell>| prefix.members.contains_key(&EntryKey::cell(cell));
        let mut ranges = Vec::<Range<usize>>::new();
        let mut next = Extension::Tail;
        for (i, cell) in cells
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, cell)| owned(cell))
        {
            if let Position::Reading(position) = self.position
                && position.key == EntryKey::cell(cell)
                && let Some(source) = Source::of(cell.as_ref())
            {
                let newer = cells[i + 1..]
                    .iter()
                    .filter(|other| {
                        owned(other) && Source::of(other.as_ref()).as_ref() == Some(&source)
                    })
                    .count();
                next = Extension::Joining(Seek {
                    cell: Arc::clone(cell),
                    position,
                    newer,
                });
            }
            if let Some(range) = ranges.last_mut()
                && range.start == i + 1
            {
                range.start = i;
            } else {
                ranges.push(i..i + 1);
            }
        }
        self.extension = next;
        ranges
    }

    pub(crate) fn finish_withdrawal(&mut self) {
        // Group replacement pins the previous viewport. Keep it stable
        // until the physical read reaches the same source occurrence.
        if !self.extension.seeking() || self.search.is_active() {
            self.release_live_reading();
        }
        self.restart_search();
        self.feed.invalidate();
        self.cache.clear();
    }

    pub(crate) fn rejoin_work(
        &mut self,
        cells: &[Arc<dyn HistoryCell>],
        inserted: Range<usize>,
        more: bool,
    ) {
        let Extension::Joining(seek) = &mut self.extension else {
            return;
        };
        if let Position::Reading(_) = self.position {
            let source = Source::of(seek.cell.as_ref());
            for index in inserted.rev() {
                if Source::of(cells[index].as_ref()) != source {
                    continue;
                }
                if seek.newer > 0 {
                    seek.newer -= 1;
                    continue;
                }
                self.position = Position::Reading(Anchor {
                    key: EntryKey::cell(&cells[index]),
                    index,
                    ..seek.position
                });
                self.extension = Extension::Tail;
                self.release_live_reading();
                return;
            }
            if more {
                return;
            }
        }
        self.extension = Extension::Tail;
        self.release_live_reading();
    }
}
