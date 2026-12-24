//! Command Center grouping, including restoration and client-local preference persistence.
//! The view owns the live choice; ordered app events save it through the existing config writer.

use super::super::App;
use super::super::agents_overview::AgentsOverviewState;
use super::super::agents_overview_discovery::matches_query;
use super::AgentsOverviewGrouping;
use super::AgentsOverviewRow;
use super::AgentsOverviewView;
use super::AgentsOverviewViewState;
use super::TaskList;
use super::browser_grouping::Section;
use crate::app::thread_browser::inventory::RECENT_HERE;
use crate::backend_id::BackendId;
use crate::legacy_core::config::edit::ConfigEdit;
use crate::legacy_core::config::edit::ConfigEditsBuilder;
use codex_app_server_protocol::Thread;
use std::collections::HashMap;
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
        rows.sort_unstable_by(|left, right| {
            left.priority()
                .cmp(&right.priority())
                .then_with(|| right.activity().cmp(&left.activity()))
                .then_with(|| left.thread.id.cmp(&right.thread.id))
                .then_with(|| left.key.backend.cmp(&right.key.backend))
        });
    }

    pub(super) fn activity(&self) -> i64 {
        self.thread.recency_at.unwrap_or(self.thread.updated_at)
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
        let matches = |row: &AgentsOverviewRow| {
            state.in_selected_tab(row)
                && (search.is_empty()
                    || row
                        .badge
                        .as_ref()
                        .is_some_and(|badge| badge.to_lowercase().contains(&search))
                    || matches_query(&row.thread, &search))
        };
        let mut indices = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(index, row)| matches(row).then_some(index))
            .collect::<Vec<_>>();
        let mut recent_here = Vec::new();
        if !state.browser.archived {
            match state.grouping {
                AgentsOverviewGrouping::Recent | AgentsOverviewGrouping::Project => {
                    // Rows arrive in priority and activity order. Promote a prefix of the
                    // directory's stopped stream, preserving both remaining orders.
                    let start =
                        indices.partition_point(|&i| self.rows[i].priority() != Section::Other);
                    let mut tail = start;
                    for pos in start..indices.len() {
                        let index = indices[pos];
                        if recent_here.len() == usize::from(RECENT_HERE) {
                            break;
                        }
                        if state.browser.in_directory(&self.rows[index]) {
                            indices[tail..=pos].rotate_right(1);
                            recent_here.push(index);
                            tail += 1;
                        }
                    }
                    if state.grouping == AgentsOverviewGrouping::Project {
                        let mut newest = HashMap::new();
                        for (rank, &index) in indices[tail..].iter().enumerate() {
                            newest.entry(self.rows[index].project_key()).or_insert(rank);
                        }
                        indices[tail..].sort_by_key(|&i| newest[&self.rows[i].project_key()]);
                    }
                }
                AgentsOverviewGrouping::Status => {
                    indices.sort_by_key(|&i| {
                        (self.rows[i].group, self.pin_rank(i).unwrap_or(usize::MAX))
                    });
                }
                AgentsOverviewGrouping::Model => {
                    indices.sort_by_key(|&i| {
                        (
                            self.pin_rank(i).unwrap_or(usize::MAX),
                            model_name(&self.rows[i].thread),
                            std::cmp::Reverse(self.rows[i].activity()),
                        )
                    });
                }
            }
        }
        // Only one parent is expanded. Its children form a suffix of the
        // backing vector, never participants in the root sort or filters.
        if !state.browser.archived
            && search.is_empty()
            && let Some(last) = self.rows.last()
            && let Some(parent) = &last.thread.attached_to_thread_id
            && let Some(position) = indices.iter().position(|&i| {
                self.rows[i].key.backend == last.key.backend && &self.rows[i].thread.id == parent
            })
        {
            let first = self
                .rows
                .partition_point(|row| row.thread.attached_to_thread_id.is_none());
            indices.splice(position + 1..position + 1, first..self.rows.len());
        }
        TaskList {
            indices,
            recent_here,
        }
    }

    pub(super) fn same_group(
        &self,
        state: &AgentsOverviewViewState,
        left: usize,
        right: usize,
    ) -> bool {
        match state.grouping {
            AgentsOverviewGrouping::Recent => true,
            AgentsOverviewGrouping::Status => self.rows[left].group == self.rows[right].group,
            AgentsOverviewGrouping::Project => {
                self.rows[left].project_key() == self.rows[right].project_key()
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
