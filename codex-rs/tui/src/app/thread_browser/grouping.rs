//! Directory-first grouping for Live, and the chronological display keys for History.

use super::AgentsOverviewGroup;
use super::AgentsOverviewView;
use super::AgentsOverviewViewState;
use codex_app_server_protocol::Thread;
use codex_app_server_protocol::ThreadSortKey;
use std::cmp::Reverse;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum LiveSection {
    Intervention,
    Directory,
    Elsewhere,
}

impl LiveSection {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Intervention => "Needs intervention",
            Self::Directory => "This directory",
            Self::Elsewhere => "Elsewhere",
        }
    }
}

pub(in crate::app) fn history_timestamp(thread: &Thread, sort: ThreadSortKey) -> i64 {
    match sort {
        ThreadSortKey::CreatedAt => thread.created_at,
        ThreadSortKey::UpdatedAt => thread.updated_at,
        ThreadSortKey::RecencyAt => thread.recency_at.unwrap_or(thread.updated_at),
        ThreadSortKey::SectionPosition => thread.section_entered_at.unwrap_or(thread.updated_at),
    }
}

pub(super) fn history_sort_label(sort: ThreadSortKey) -> &'static str {
    match sort {
        ThreadSortKey::CreatedAt => "Created",
        ThreadSortKey::UpdatedAt => "Updated",
        ThreadSortKey::RecencyAt => "Activity",
        ThreadSortKey::SectionPosition => "Saved",
    }
}

impl AgentsOverviewView {
    pub(super) fn live_section(
        &self,
        state: &AgentsOverviewViewState,
        index: usize,
    ) -> LiveSection {
        let row = &self.rows[index];
        if row.group == AgentsOverviewGroup::NeedsIntervention {
            LiveSection::Intervention
        } else if state.browser.in_directory(row) {
            LiveSection::Directory
        } else {
            LiveSection::Elsewhere
        }
    }

    pub(super) fn order_live_directory(
        &self,
        state: &AgentsOverviewViewState,
        visible: impl Iterator<Item = usize>,
    ) -> Vec<usize> {
        let mut visible = visible.collect::<Vec<_>>();
        visible.sort_by_cached_key(|&index| {
            let row = &self.rows[index];
            let section = self.live_section(state, index);
            let rank = self.pin_rank(index);
            (
                section,
                (section == LiveSection::Directory).then_some(row.group),
                (section == LiveSection::Elsewhere).then(|| row.project_key()),
                rank.is_none(),
                rank,
                row.thread.section.as_ref().map(|s| s.name.as_str()),
                Reverse(row.thread.updated_at),
            )
        });
        visible
    }

    pub(super) fn same_live_directory_group(
        &self,
        state: &AgentsOverviewViewState,
        left: usize,
        right: usize,
    ) -> bool {
        let section = self.live_section(state, left);
        section == self.live_section(state, right)
            && match section {
                LiveSection::Intervention => true,
                LiveSection::Directory => self.rows[left].group == self.rows[right].group,
                LiveSection::Elsewhere => {
                    self.rows[left].project_key() == self.rows[right].project_key()
                }
            }
    }
}
