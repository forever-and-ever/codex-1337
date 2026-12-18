//! Command Center grouping, including restoration and client-local preference persistence.
//! The view owns the live choice; ordered app events save it through the existing config writer.

use super::super::App;
use super::super::agents_overview::AgentsOverviewState;
use super::super::agents_overview_discovery::matches_query;
use super::AgentsOverviewGroup;
use super::AgentsOverviewGrouping;
use super::AgentsOverviewRow;
use super::AgentsOverviewView;
use super::AgentsOverviewViewState;
use super::TaskList;
use crate::backend_id::BackendId;
use crate::legacy_core::config::edit::ConfigEdit;
use crate::legacy_core::config::edit::ConfigEditsBuilder;
use chrono::Utc;
use codex_app_server_protocol::Thread;
use std::path::Path;

pub(super) fn model_name(thread: &Thread) -> &str {
    thread
        .model
        .as_deref()
        .filter(|model| !model.is_empty())
        .unwrap_or("Unknown")
}

impl AgentsOverviewRow {
    pub(in crate::app) fn order_live(rows: &mut [Self]) {
        // Classify the merged inventory once, after family status and host deduplication.
        let cutoff = Utc::now().timestamp() - 24 * 60 * 60;
        for row in rows.iter_mut() {
            if row.group == AgentsOverviewGroup::Unloaded && row.thread.updated_at > cutoff {
                row.group = AgentsOverviewGroup::Stopped;
            }
        }
        rows.sort_unstable_by(|left, right| {
            left.group
                .cmp(&right.group)
                .then_with(|| right.thread.updated_at.cmp(&left.thread.updated_at))
                .then_with(|| left.thread.id.cmp(&right.thread.id))
                .then_with(|| left.key.backend.cmp(&right.key.backend))
        });
    }

    pub(super) fn project_key(&self) -> (&Path, BackendId) {
        (self.thread.cwd.as_path(), self.key.backend)
    }
}

impl AgentsOverviewView {
    pub(super) fn is_pinned(&self, index: usize) -> bool {
        self.pin_rank(index).is_some()
    }

    pub(super) fn pin_rank(&self, index: usize) -> Option<usize> {
        let row = &self.rows[index];
        if !self.owns_row(row) {
            return None;
        }
        self.pinned_thread_ranks
            .as_ref()?
            .get(&row.key.thread_id)
            .copied()
    }

    pub(in crate::app) fn visible_indices(&self) -> Vec<usize> {
        self.visible_tasks().indices
    }

    pub(super) fn visible_tasks(&self) -> TaskList {
        let state = self.state();
        let search = state.search.to_lowercase();
        let history = state.browsing_history();
        let matches = |row: &AgentsOverviewRow| {
            state.in_selected_tab(row)
                && (search.is_empty()
                    || row
                        .badge
                        .as_ref()
                        .is_some_and(|badge| badge.to_lowercase().contains(&search))
                    || matches_query(&row.thread, &search))
        };
        // A page or host can change which tier wins without changing the user's toggle.
        let tier = |hidden: bool| {
            let state = &*state;
            self.rows
                .iter()
                .enumerate()
                .filter_map(move |(index, row)| {
                    (state.hidden_unloaded(row) == hidden && matches(row)).then_some(index)
                })
                .peekable()
        };
        let mut visible = tier(false);
        let mut show_unloaded = history || state.show_unloaded;
        if !show_unloaded && !search.is_empty() && visible.peek().is_none() {
            visible = tier(true);
            show_unloaded = visible.peek().is_some();
        }
        let indices = match state.grouping {
            _ if history => visible.collect(),
            AgentsOverviewGrouping::Project if state.browser.directory.is_some() => {
                self.order_live_directory(&state, visible)
            }
            AgentsOverviewGrouping::Recent => {
                let mut visible = visible.collect::<Vec<_>>();
                visible.sort_by_cached_key(|&index| {
                    let rank = self.pin_rank(index);
                    (
                        rank.is_none(),
                        rank,
                        std::cmp::Reverse(self.rows[index].thread.updated_at),
                    )
                });
                visible
            }
            AgentsOverviewGrouping::Project => {
                let mut visible = visible.collect::<Vec<_>>();
                visible.sort_by_cached_key(|&index| {
                    let row = &self.rows[index];
                    let rank = self.pin_rank(index);
                    (
                        row.group,
                        row.project_key(),
                        rank.is_none(),
                        rank,
                        std::cmp::Reverse(row.thread.updated_at),
                    )
                });
                visible
            }
            grouping @ (AgentsOverviewGrouping::Status | AgentsOverviewGrouping::Model) => {
                let (mut pinned, mut unpinned): (Vec<_>, Vec<_>) =
                    visible.partition(|&index| self.is_pinned(index));
                pinned.sort_by_key(|&index| self.pin_rank(index));
                if grouping == AgentsOverviewGrouping::Status {
                    pinned.extend(unpinned);
                    // Stable sorting keeps pin order, then the supplied newest-first order.
                    pinned.sort_by_key(|&index| self.rows[index].group);
                } else {
                    unpinned.sort_by_key(|&index| {
                        (
                            model_name(&self.rows[index].thread),
                            std::cmp::Reverse(self.rows[index].thread.updated_at),
                        )
                    });
                    pinned.extend(unpinned);
                }
                pinned
            }
        };
        TaskList {
            indices,
            show_unloaded,
        }
    }

    pub(super) fn same_group(
        &self,
        state: &AgentsOverviewViewState,
        left: usize,
        right: usize,
    ) -> bool {
        match state.grouping {
            AgentsOverviewGrouping::Project if state.browser.directory.is_some() => {
                self.same_live_directory_group(state, left, right)
            }
            AgentsOverviewGrouping::Recent => true,
            AgentsOverviewGrouping::Status => self.rows[left].group == self.rows[right].group,
            AgentsOverviewGrouping::Project => {
                self.rows[left].group == self.rows[right].group
                    && self.rows[left].project_key() == self.rows[right].project_key()
            }
            AgentsOverviewGrouping::Model if self.is_pinned(left) || self.is_pinned(right) => {
                self.is_pinned(left) && self.is_pinned(right)
            }
            AgentsOverviewGrouping::Model => {
                model_name(&self.rows[left].thread) == model_name(&self.rows[right].thread)
            }
        }
    }
}

impl AgentsOverviewState {
    pub(in super::super) fn new(grouping: codex_config::types::AgentsOverviewGrouping) -> Self {
        let state = Self::default();
        state
            .view_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .grouping = grouping;
        state
    }
}

impl App {
    pub(in super::super) async fn persist_agents_overview_grouping(
        &mut self,
        grouping: AgentsOverviewGrouping,
    ) {
        self.local_settings.tui.agents_overview_grouping = grouping;
        let edit = ConfigEdit::SetPath {
            segments: vec!["tui".to_string(), "agents_overview_grouping".to_string()],
            value: grouping.as_str().into(),
        };
        if let Err(err) =
            ConfigEditsBuilder::for_config_path(self.local_settings.user_config_path.as_path())
                .with_edits([edit])
                .apply()
                .await
        {
            self.add_agents_overview_error(format!(
                "Failed to save Command Center grouping: {err}"
            ));
        }
    }
}
