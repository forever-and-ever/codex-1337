//! One inventory. The launch action only determines what happens on selection.

pub(crate) mod actions;
pub(crate) mod inventory;
pub(in crate::app) mod startup_input;

use super::AGENTS_OVERVIEW_VIEW_ID;
use super::App;
use super::AppRunControl;
use super::agents_overview_backends::AgentsOverviewThread;
use super::agents_overview_view::AgentsOverviewRow;
use crate::app_server_session::AppServerSession;
use crate::backend_id::BackendId;
use crate::tui::Tui;
use codex_app_server_protocol::ThreadSortKey;
use color_eyre::Result;
use std::path::PathBuf;
use std::sync::PoisonError;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum HistoryAction {
    Resume,
    ResumeParentOf(codex_protocol::ThreadId),
    Fork,
}

#[derive(Debug)]
pub(crate) enum BrowserCommand {
    ToggleScope,
    ToggleArchive,
    ToggleSort,
    SearchChanged,
    More,
    Activate(AgentsOverviewThread),
    Fork(AgentsOverviewThread),
    Sides(AgentsOverviewThread),
    Preview(AgentsOverviewThread),
    Unload(AgentsOverviewThread),
    Restore(AgentsOverviewThread),
    StartFresh,
}

#[derive(Clone, Debug)]
pub(crate) struct BrowserState {
    pub(crate) intent: HistoryAction,
    pub(crate) directory_only: bool,
    pub(crate) directory: Option<(BackendId, PathBuf)>,
    pub(crate) archived: bool,
    pub(crate) sort: ThreadSortKey,
    pub(crate) generation: Uuid,
    pub(in crate::app) action: Option<actions::BrowserActivity>,
}

impl Default for BrowserState {
    fn default() -> Self {
        Self {
            intent: HistoryAction::Resume,
            directory_only: false,
            directory: None,
            archived: false,
            sort: ThreadSortKey::RecencyAt,
            generation: Uuid::new_v4(),
            action: None,
        }
    }
}

impl BrowserState {
    pub(crate) fn scoped(&self) -> bool {
        self.archived || self.directory_only
    }

    pub(in crate::app) fn in_directory(&self, row: &AgentsOverviewRow) -> bool {
        self.directory.as_ref().is_some_and(|(owner, cwd)| {
            *owner == row.key.backend
                && (row.directory_receipt == Some(self.generation)
                    || row.thread.cwd.as_path() == cwd.as_path())
        })
    }
}

impl App {
    pub(in crate::app) fn browser_thread_selected(&self) -> Option<AgentsOverviewThread> {
        let index = self
            .chat_widget
            .selected_index_for_active_view(AGENTS_OVERVIEW_VIEW_ID)?;
        self.agents_overview.visible_threads.get(index).copied()
    }

    pub(in crate::app) fn invalidate_browser_query(&self) {
        self.agents_overview
            .view_state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .browser
            .generation = Uuid::new_v4();
    }

    pub(in crate::app) fn open_thread_browser(
        &mut self,
        server: &AppServerSession,
        intent: HistoryAction,
    ) {
        let cwd = if self.current_displayed_thread_id().is_some() {
            Some(self.chat_widget.session_cwd().to_path_buf())
        } else if server.uses_remote_workspace() {
            server
                .remote_cwd_override()
                .map(std::path::Path::to_path_buf)
        } else {
            Some(self.launch_cwd.clone())
        };
        let browser = BrowserState {
            intent,
            directory: cwd.map(|cwd| (server.backend_id(), cwd)),
            ..BrowserState::default()
        };
        self.agents_overview
            .view_state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .enter_thread_browser(browser);
        // Switching focus in the open window must not push a second copy of it onto the stack.
        if self
            .chat_widget
            .selected_index_for_present_view(AGENTS_OVERVIEW_VIEW_ID)
            .is_some()
        {
            self.refresh_agents_overview_observers(server);
            if !self.reconnect.offline {
                self.refresh_agents_overview_threads(server);
            }
            self.repaint_agents_overview();
        } else {
            self.open_agents_overview(server);
        }
        self.refresh_browser_history(server, false);
    }

    pub(in crate::app) async fn handle_browser_command(
        &mut self,
        tui: &mut Tui,
        server: &mut AppServerSession,
        command: BrowserCommand,
    ) -> Result<AppRunControl> {
        if self
            .chat_widget
            .selected_index_for_active_view(AGENTS_OVERVIEW_VIEW_ID)
            .is_none()
        {
            return Ok(AppRunControl::Continue);
        }
        match command {
            BrowserCommand::More => self.refresh_browser_history(server, true),
            BrowserCommand::Sides(key) if self.browser_thread_selected() == Some(key) => {
                self.toggle_browser_sides(server, key);
            }
            BrowserCommand::Preview(key) if self.browser_thread_selected() == Some(key) => {
                self.preview_browser_thread(server, key);
            }
            BrowserCommand::Unload(key) if self.browser_thread_selected() == Some(key) => {
                self.unload_browser_thread(server, key);
            }
            BrowserCommand::Restore(key) if self.browser_thread_selected() == Some(key) => {
                self.restore_browser_thread(server, key);
            }
            BrowserCommand::Activate(key) if self.browser_thread_selected() == Some(key) => {
                let action = self
                    .agents_overview
                    .view_state
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .browser
                    .intent;
                self.activate_browser_history(tui, server, key, action);
            }
            BrowserCommand::Fork(key)
                if self.browser_thread_selected() == Some(key)
                    && server.backend_id() == key.backend =>
            {
                self.activate_browser_history(tui, server, key, HistoryAction::Fork);
            }
            BrowserCommand::StartFresh => {
                return Box::pin(self.cancel_history_browser(tui, server)).await;
            }
            BrowserCommand::SearchChanged => self.search_browser_history(server),
            BrowserCommand::ToggleScope
            | BrowserCommand::ToggleArchive
            | BrowserCommand::ToggleSort => {
                {
                    let mut state = self
                        .agents_overview
                        .view_state
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    let browser = &mut state.browser;
                    match command {
                        BrowserCommand::ToggleScope if browser.directory.is_some() => {
                            browser.directory_only = !browser.directory_only;
                        }
                        BrowserCommand::ToggleArchive
                            if browser.intent == HistoryAction::Resume =>
                        {
                            browser.archived = !browser.archived;
                        }
                        BrowserCommand::ToggleSort if browser.archived => {
                            browser.sort = if browser.sort == ThreadSortKey::CreatedAt {
                                ThreadSortKey::RecencyAt
                            } else {
                                ThreadSortKey::CreatedAt
                            }
                        }
                        _ => return Ok(AppRunControl::Continue),
                    }
                    browser.generation = Uuid::new_v4();
                    state.reset_browser_filters();
                }
                self.refresh_browser_history(server, false);
                self.repaint_agents_overview();
            }
            BrowserCommand::Activate(_)
            | BrowserCommand::Fork(_)
            | BrowserCommand::Sides(_)
            | BrowserCommand::Preview(_)
            | BrowserCommand::Unload(_)
            | BrowserCommand::Restore(_) => {}
        }
        Ok(AppRunControl::Continue)
    }
}
