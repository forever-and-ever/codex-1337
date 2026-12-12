//! One interactive thread inventory. Entry describes what Enter means, not which daemon to start.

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
    Fork,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum BrowserEntry {
    #[default]
    Live,
    History {
        action: HistoryAction,
        all: bool,
        include_non_interactive: bool,
    },
}

impl BrowserEntry {
    pub(crate) const fn resume() -> Self {
        Self::History {
            action: HistoryAction::Resume,
            all: false,
            include_non_interactive: false,
        }
    }

    pub(crate) const fn history_action(self) -> Option<HistoryAction> {
        match self {
            Self::History { action, .. } => Some(action),
            Self::Live => None,
        }
    }

    pub(crate) const fn show_all(self) -> bool {
        matches!(self, Self::History { all: true, .. })
    }

    pub(crate) const fn include_non_interactive(self) -> bool {
        match self {
            Self::History {
                include_non_interactive,
                ..
            } => include_non_interactive,
            Self::Live => true,
        }
    }
}

#[derive(Debug)]
pub(crate) enum BrowserCommand {
    ShowLive,
    ToggleScope,
    ToggleArchive,
    ToggleSort,
    SearchChanged,
    More,
    Activate(AgentsOverviewThread),
    Fork(AgentsOverviewThread),
    Preview(AgentsOverviewThread),
    Restore(AgentsOverviewThread),
    StartFresh,
}

#[derive(Clone, Debug)]
pub(crate) struct BrowserState {
    pub(crate) entry: BrowserEntry,
    pub(crate) shared: bool,
    pub(in crate::app) preparing_live: Option<Uuid>,
    pub(in crate::app) bookmark: Option<super::agents_overview_view::browser_focus::LiveBookmark>,
    pub(crate) directory: Option<(BackendId, PathBuf)>,
    pub(crate) archived: bool,
    pub(crate) sort: ThreadSortKey,
    pub(crate) generation: Uuid,
    pub(in crate::app) action: Option<actions::BrowserBusy>,
}

impl Default for BrowserState {
    fn default() -> Self {
        Self {
            entry: BrowserEntry::Live,
            shared: false,
            preparing_live: None,
            bookmark: None,
            directory: None,
            archived: false,
            sort: ThreadSortKey::UpdatedAt,
            generation: Uuid::new_v4(),
            action: None,
        }
    }
}

impl BrowserState {
    pub(crate) fn returns_to_live(&self) -> bool {
        self.bookmark.is_some()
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
    pub(in crate::app) fn browsing_live_threads(&self) -> bool {
        self.agents_overview
            .view_state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .browser
            .entry
            == BrowserEntry::Live
    }

    pub(in crate::app) fn browser_thread_selected(&self) -> Option<AgentsOverviewThread> {
        let index = self
            .chat_widget
            .selected_index_for_active_view(AGENTS_OVERVIEW_VIEW_ID)?;
        self.agents_overview.visible_threads.get(index).copied()
    }

    /// Saved startup deliberately had no account-bound catalogue. Live needs the normal
    /// dashboard bootstrap before it can offer New or attach through its supervision path.
    pub(in crate::app) fn request_live_browser(&mut self, server: &AppServerSession) {
        use super::turn_submissions::ui_requests::UiRequestKind;
        use super::turn_submissions::ui_requests::UiRequestScope;
        if self.startup_history_input.is_none() {
            self.open_thread_browser(server, BrowserEntry::Live);
            return;
        }
        let ticket = Uuid::new_v4();
        {
            let mut state = self
                .agents_overview
                .view_state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if state.browser.preparing_live.is_some() {
                return;
            }
            state.browser.preparing_live = Some(ticket);
        }
        let mut view = server.request_view();
        let config = self.config.clone();
        self.request_server(
            server,
            UiRequestScope::Connection,
            UiRequestKind::ReadOnly,
            "open live dashboard",
            move |_| async move {
                let result = tokio::time::timeout(
                    std::time::Duration::from_secs(30),
                    view.bootstrap(&config),
                )
                .await;
                Ok(match result {
                    Ok(result) => result.map_err(|err| err.to_string()),
                    Err(_) => Err("the backend did not respond within 30 seconds".to_owned()),
                })
            },
            move |app, server, result| {
                {
                    let mut state = app
                        .agents_overview
                        .view_state
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    if state.browser.preparing_live != Some(ticket) {
                        return Ok(());
                    }
                    state.browser.preparing_live = None;
                }
                if !app.chat_widget.active_view_is(AGENTS_OVERVIEW_VIEW_ID)
                    || app.server_operations.preview(None).navigation.is_some()
                {
                    return Ok(());
                }
                match result
                    .map_err(ToString::to_string)
                    .and_then(|result| result)
                {
                    Ok(bootstrap) => {
                        app.install_startup_history_catalog(server, &bootstrap);
                        app.open_thread_browser(server, BrowserEntry::Live);
                    }
                    Err(error) => app.add_agents_overview_error(format!(
                        "Couldn't open live dashboard: {error}"
                    )),
                }
                Ok(())
            },
        );
        self.chat_widget.request_redraw();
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
        mut entry: BrowserEntry,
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
        if let BrowserEntry::History { ref mut all, .. } = entry
            && cwd.is_none()
        {
            *all = true;
        }
        let browser = BrowserState {
            entry,
            shared: !matches!(self.app_server_target, crate::AppServerTarget::Embedded),
            directory: cwd.map(|cwd| (server.backend_id(), cwd)),
            ..BrowserState::default()
        };
        let open = self.chat_widget.active_view_is(AGENTS_OVERVIEW_VIEW_ID);
        let selected = self.browser_thread_selected();
        let restored = self
            .agents_overview
            .view_state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .enter_thread_browser(browser, open, selected);
        if let Some(key) = restored {
            self.agents_overview.selection_after_removal = Some(key);
        }
        // Switching focus in the open window must not push a second copy of it onto the stack.
        if self
            .chat_widget
            .selected_index_for_present_view(AGENTS_OVERVIEW_VIEW_ID)
            .is_some()
        {
            if entry == BrowserEntry::Live {
                self.refresh_agents_overview_observers(server);
                if !self.reconnect.offline {
                    self.refresh_agents_overview_threads(server);
                }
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
        // Any other intent supersedes a requested transition, even if a read is already in flight.
        if !matches!(command, BrowserCommand::ShowLive) {
            self.agents_overview
                .view_state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .browser
                .preparing_live = None;
        }
        match command {
            BrowserCommand::ShowLive => {
                if !matches!(self.app_server_target, crate::AppServerTarget::Embedded) {
                    self.request_live_browser(server);
                }
            }
            BrowserCommand::More => self.refresh_browser_history(server, true),
            BrowserCommand::Preview(key) if self.browser_thread_selected() == Some(key) => {
                self.preview_browser_thread(server, key);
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
                    .entry
                    .history_action();
                if let Some(action) = action {
                    self.activate_browser_history(tui, server, key, action);
                }
            }
            BrowserCommand::Fork(key)
                if self.browser_thread_selected() == Some(key)
                    && server.backend_id() == key.backend =>
            {
                self.activate_browser_history(tui, server, key, HistoryAction::Fork);
            }
            BrowserCommand::StartFresh => {
                let live = self
                    .agents_overview
                    .view_state
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .browser
                    .returns_to_live();
                if live {
                    self.request_live_browser(server);
                } else {
                    return Box::pin(self.cancel_history_browser(tui, server)).await;
                }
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
                    let BrowserEntry::History { action, all, .. } = &mut browser.entry else {
                        return Ok(AppRunControl::Continue);
                    };
                    match command {
                        BrowserCommand::ToggleScope if browser.directory.is_some() => *all = !*all,
                        BrowserCommand::ToggleArchive if *action == HistoryAction::Resume => {
                            browser.archived = !browser.archived;
                        }
                        BrowserCommand::ToggleSort => {
                            browser.sort = if browser.sort == ThreadSortKey::CreatedAt {
                                ThreadSortKey::UpdatedAt
                            } else {
                                ThreadSortKey::CreatedAt
                            }
                        }
                        _ => return Ok(AppRunControl::Continue),
                    }
                    browser.generation = Uuid::new_v4();
                }
                self.refresh_browser_history(server, false);
                self.repaint_agents_overview();
            }
            BrowserCommand::Activate(_)
            | BrowserCommand::Fork(_)
            | BrowserCommand::Preview(_)
            | BrowserCommand::Restore(_) => {}
        }
        Ok(AppRunControl::Continue)
    }
}
