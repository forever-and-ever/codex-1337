use super::AgentsOverviewGroup;
use super::AgentsOverviewRow;
use super::TaskList;
use codex_app_server_protocol::Thread;
use codex_app_server_protocol::ThreadSortKey;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Section {
    Intervention,
    Running,
    RecentHere,
    Other,
}

impl Section {
    pub(super) fn label(self, tasks: &TaskList, rows: &[AgentsOverviewRow]) -> &'static str {
        match self {
            Self::Intervention => "Needs intervention",
            Self::Running => {
                let mut visible = tasks.indices.iter().filter_map(|&i| rows.get(i));
                if !visible
                    .clone()
                    .any(|row| row.group == AgentsOverviewGroup::Stopped && row.mark.is_some())
                {
                    "Running"
                } else if visible.any(|row| row.group == AgentsOverviewGroup::Active) {
                    "Running and marked"
                } else {
                    "Marked"
                }
            }
            Self::RecentHere => "Recent here",
            Self::Other => "Other conversations",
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

impl AgentsOverviewRow {
    pub(super) fn priority(&self) -> Section {
        match self.group {
            AgentsOverviewGroup::NeedsIntervention => Section::Intervention,
            AgentsOverviewGroup::Active => Section::Running,
            AgentsOverviewGroup::Stopped if self.mark.is_some() => Section::Running,
            AgentsOverviewGroup::Stopped => Section::Other,
        }
    }
}

impl TaskList {
    pub(super) fn section(&self, index: usize, row: &AgentsOverviewRow) -> Section {
        if self.recent_here.contains(&index) {
            Section::RecentHere
        } else {
            row.priority()
        }
    }
}
