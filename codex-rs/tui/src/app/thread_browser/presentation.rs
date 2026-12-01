//! Browser-specific projection for the shared fullscreen list.

use super::super::browser_grouping::history_sort_label;
use super::AgentsOverviewThread;
use super::AgentsOverviewView;
use super::AgentsOverviewViewState;
use super::history_timestamp;
use super::render::center_inset;
use super::render::line;
use super::render::row;
use crate::app::thread_browser::HistoryAction;
use crate::app::thread_browser::actions::BrowserBusy;
use codex_app_server_protocol::Thread;
use codex_app_server_protocol::ThreadSortKey;
use codex_config::types::SessionPickerViewMode;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Stylize;

pub(super) fn render_history_heading(
    state: &AgentsOverviewViewState,
    header: Rect,
    buf: &mut Buffer,
) -> bool {
    let Some(action) = state.browser.entry.history_action() else {
        return false;
    };
    let title = if state.browser.preparing_live.is_some() {
        "Opening live dashboard…"
    } else {
        match action {
            HistoryAction::Resume => "Resume a previous session",
            HistoryAction::Fork => "Fork a previous session",
        }
    };
    let scope = if state.browser.directory.is_none() || state.browser.entry.show_all() {
        "All directories"
    } else {
        "This directory"
    };
    let sort = history_sort_label(state.browser.sort);
    let archive = if state.browser.archived {
        "  ·  Archived"
    } else {
        ""
    };
    line(title.bold(), center_inset(header), buf);
    line(
        format!("{scope}  ·  Sort: {sort}{archive}").dim(),
        center_inset(row(header, /*offset*/ 1, /*height*/ 1)),
        buf,
    );
    true
}

#[derive(Clone, Copy)]
pub(super) struct HistoryDisplay {
    sort: ThreadSortKey,
    archived: bool,
    density: SessionPickerViewMode,
}

impl HistoryDisplay {
    pub(super) fn labels(self) -> (&'static str, &'static str) {
        ("Sessions", history_sort_label(self.sort))
    }

    pub(super) fn timestamp(self, thread: &Thread) -> i64 {
        history_timestamp(thread, self.sort)
    }

    pub(super) fn status(self) -> Option<&'static str> {
        self.archived.then_some("Archived")
    }

    pub(super) fn show_directory(self) -> bool {
        self.density == SessionPickerViewMode::Comfortable
    }
}

pub(super) fn browser_action_label(
    state: &AgentsOverviewViewState,
    key: AgentsOverviewThread,
) -> Option<&'static str> {
    state
        .browser
        .action
        .filter(|action| action.key() == key)
        .map(BrowserBusy::label)
}

impl AgentsOverviewView {
    pub(super) fn history_display(
        &self,
        state: &AgentsOverviewViewState,
    ) -> Option<HistoryDisplay> {
        state.browsing_history().then_some(HistoryDisplay {
            sort: state.browser.sort,
            archived: state.browser.archived,
            density: self.history_density,
        })
    }

    pub(super) fn browser_busy_notice(&self, state: &AgentsOverviewViewState) -> Option<String> {
        let row = self.rows.get(self.selected)?;
        browser_action_label(state, row.key).map(str::to_owned)
    }

    pub(super) fn directory_loading_notice(
        &self,
        state: &AgentsOverviewViewState,
    ) -> Option<String> {
        (!state.browsing_history() && self.browser_page.loading)
            .then(|| "Loading tasks in this directory…".to_owned())
    }

    pub(super) fn empty_history_message(&self, state: &AgentsOverviewViewState) -> &'static str {
        if self.browser_page.loading {
            "Loading session history…"
        } else if self.browser_page.failed {
            "Could not load session history"
        } else if !state.search.is_empty() {
            "No matching sessions"
        } else if state.browser.archived {
            "No archived sessions"
        } else {
            "No sessions yet"
        }
    }

    pub(super) fn history_more_message(&self) -> &'static str {
        if self.browser_page.loading {
            "Loading more…"
        } else if self.browser_page.failed {
            "Show more (retry)"
        } else {
            "Show more"
        }
    }
}
