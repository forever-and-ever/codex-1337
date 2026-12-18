//! Status filters and viewport state survive refreshes of the shared task projection.

mod commands;
mod hints;
mod input;
mod navigation;
#[path = "../thread_browser/presentation.rs"]
mod presentation;
mod render;
mod rows;

use super::*;
pub(in crate::app) use commands::Mode;
pub(super) use hints::GuideViewport;
use navigation::SectionDirection;

// Counts and filtering use the same status groups.
pub(super) const TASK_FILTERS: &[Option<AgentsOverviewGroup>] = &[
    None,
    Some(AgentsOverviewGroup::NeedsIntervention),
    Some(AgentsOverviewGroup::Active),
    Some(AgentsOverviewGroup::Stopped),
    Some(AgentsOverviewGroup::Unloaded),
];

fn status_groups(show_unloaded: bool) -> &'static [Option<AgentsOverviewGroup>] {
    match TASK_FILTERS.split_last() {
        Some((Some(AgentsOverviewGroup::Unloaded), loaded)) if !show_unloaded => loaded,
        _ => TASK_FILTERS,
    }
}

impl super::super::App {
    pub(in crate::app) fn agents_shortcut_mode(&self) -> Option<Mode> {
        (self.overlay.is_none()
            && self
                .chat_widget
                .selected_index_for_active_view(AGENTS_OVERVIEW_VIEW_ID)
                .is_some())
        .then(|| {
            self.agents_overview
                .view_state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .command_mode()
        })
    }
}

impl AgentsOverviewView {
    pub(in crate::app::agents_overview_view) fn selectable_indices(&self) -> Vec<usize> {
        self.selectable_tasks().indices
    }

    fn selectable_tasks(&self) -> TaskList {
        let mut tasks = self.visible_tasks();
        if self.show_more_available(&self.state()) {
            tasks.indices.push(usize::MAX);
        }
        tasks
    }

    pub(in crate::app) fn reconcile_command_center_selection(&mut self) {
        let visible = self.selectable_indices();
        if !visible.contains(&self.selected) {
            self.selected = visible.first().copied().unwrap_or(usize::MAX);
            self.state().show_more_selected = false;
        }
    }
}
