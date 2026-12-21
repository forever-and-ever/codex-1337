use super::AgentsOverviewGroup;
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
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Intervention => "Needs intervention",
            Self::Running => "Running",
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

impl TaskList {
    pub(super) fn section(&self, index: usize, group: AgentsOverviewGroup) -> Section {
        match group {
            AgentsOverviewGroup::NeedsIntervention => Section::Intervention,
            AgentsOverviewGroup::Active => Section::Running,
            AgentsOverviewGroup::Stopped if self.recent_here.contains(&index) => {
                Section::RecentHere
            }
            AgentsOverviewGroup::Stopped => Section::Other,
        }
    }
}
