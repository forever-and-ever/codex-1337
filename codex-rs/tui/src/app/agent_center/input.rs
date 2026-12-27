//! Dispatch the command advertised for the current view mode.

use super::commands::Command;
use super::commands::Mode;
use super::*;
use crate::app::agents_task_directory::TaskDirectoryRequest;
use crate::app::thread_browser::BrowserCommand;
use crossterm::event::KeyEventKind;

impl AgentsOverviewView {
    pub(in crate::app::agents_overview_view) fn handle_center_key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        let indices = self.selectable_indices();
        let state = self.state();
        let mode = state.command_mode();
        let command = self
            .resolved_commands(mode, &state, &indices)
            .into_iter()
            .find(|entry| entry.matches(key));
        drop(state);
        if let Some(entry) = command {
            if entry.captions.is_some() {
                self.run_center_command(entry.command, mode, key, &indices);
            }
            return;
        }
        match mode {
            Mode::Search
                if is_plain_text_key_event(key)
                    && let KeyCode::Char(character) = key.code =>
            {
                self.edit_input(|input| input.push(character));
            }
            Mode::Rename => self.state().input.input(key),
            _ => {}
        }
    }

    pub(in crate::app::agents_overview_view) fn cancel_center(&mut self) -> CancellationEvent {
        let mut state = self.state();
        if state.help.take().is_some() {
            return CancellationEvent::Handled;
        }
        if !state.editing_metadata() {
            return CancellationEvent::NotHandled;
        }
        let restore = state.searching.then_some(state.browse_selection);
        let reload_history = state.searching && state.browser.scoped() && !state.search.is_empty();
        state.history = None;
        state.searching = false;
        state.rename_target = None;
        state.search.clear();
        state.input.set_text_clearing_elements("");
        drop(state);
        if let Some(selected) = restore {
            self.selected = selected
                .and_then(|key| self.rows.iter().position(|row| row.key == key))
                .unwrap_or(usize::MAX);
            self.state().show_more_selected = self.selected == usize::MAX;
        }
        self.reconcile_command_center_selection();
        if reload_history {
            self.send_browser(BrowserCommand::SearchChanged);
        }
        CancellationEvent::Handled
    }

    fn activate_more(&self) {
        if self.state().history.is_some() {
            self.load_search_matches(/*additional*/ 10);
        } else {
            self.state().loading = true;
            self.app_event_tx.send(AppEvent::ShowMoreAgentsOverview);
        }
    }

    fn activate_center(&mut self, mode: Mode) {
        if mode == Mode::Rename {
            let mut state = self.state();
            let Some(target) = state.rename_target.take() else {
                unreachable!("rename command requires a target");
            };
            let name = state.input.text().trim().to_owned();
            state.input.set_text_clearing_elements("");
            drop(state);
            self.send_command(AgentsOverviewCommand::Rename(target.thread_id, name));
            self.reconcile_command_center_selection();
        } else if self.selected == usize::MAX {
            self.activate_more();
        } else {
            let row = &self.rows[self.selected];
            self.app_event_tx.send(if self.combined {
                AppEvent::OpenBackendThread {
                    backend: row.key.backend,
                    thread_id: row.key.thread_id,
                }
            } else {
                AppEvent::SelectAgentsOverviewThread {
                    thread_id: row.key.thread_id,
                }
            });
            if mode == Mode::Search {
                let mut state = self.state();
                state.history = None;
                state.search.clear();
                state.searching = false;
            }
        }
    }

    fn run_center_command(
        &mut self,
        command: Command,
        mode: Mode,
        key: KeyEvent,
        indices: &[usize],
    ) {
        use Command::*;
        let task = || &self.rows[self.selected];
        if mode != Mode::Guide
            && matches!(command, Move(ListAction::MoveDown | ListAction::PageDown))
            && self.selected != usize::MAX
            && indices.last() == Some(&usize::MAX)
            && indices.iter().rev().nth(1) == Some(&self.selected)
        {
            let state = self.state();
            if state.browser.scoped() {
                if !self.browser_page.failed {
                    if !self.browser_page.loading {
                        self.send_browser(BrowserCommand::More);
                    }
                    return;
                }
            } else if !state.refresh_failed
                && !state.history.as_ref().is_some_and(|search| search.failed)
            {
                if !state.loading {
                    drop(state);
                    self.activate_more();
                }
                return;
            }
        }
        if self.route_browser_command(command, mode, key.kind) {
            return;
        }
        match command {
            Guide if key.kind == KeyEventKind::Press => {
                let mut state = self.state();
                state.help = if mode == Mode::Guide {
                    None
                } else {
                    Some(GuideViewport::default())
                };
            }
            Guide => {}
            // ChatWidget owns the quit operation. Ctrl+C enters here only in direct view tests.
            Quit => {}
            Cancel => {
                if matches!(self.cancel_center(), CancellationEvent::NotHandled) {
                    self.state().completion = Some(ViewCompletion::Cancelled);
                }
            }
            Move(action) if mode == Mode::Guide => {
                if let Some(guide) = &mut self.state().help {
                    guide.scroll(action);
                }
            }
            Move(ListAction::MoveUp) => self.move_selection(/*forward*/ false),
            Move(ListAction::MoveDown) => self.move_selection(/*forward*/ true),
            Move(action @ (ListAction::PageUp | ListAction::PageDown)) => {
                self.page_selection(action)
            }
            Move(action @ (ListAction::JumpTop | ListAction::JumpBottom)) => {
                self.selected = if action == ListAction::JumpTop {
                    indices[0]
                } else {
                    indices[indices.len() - 1]
                };
                self.state().show_more_selected = self.selected == usize::MAX;
            }
            Move(_) => unreachable!("non-navigation list action in Agents inventory"),
            Section(direction) => self.select_section(direction),
            Activate => self.activate_center(mode),
            Filter(direction) => {
                let mut state = self.state();
                let count = TASK_FILTERS.len();
                let step = match direction {
                    SectionDirection::Next => 1,
                    SectionDirection::Previous => count - 1,
                };
                state.status_filter = (state.status_filter + step) % count;
                state.scroll = 0;
                drop(state);
                self.reconcile_command_center_selection();
            }
            Erase => {
                self.edit_input(|input| {
                    input.pop();
                });
            }
            Search if mode == Mode::Search => {
                self.cancel_center();
            }
            Search => {
                let mut state = self.state();
                state.browse_selection = self.rows.get(self.selected).map(|row| row.key);
                state.searching = true;
            }
            Group => {
                let mut state = self.state();
                state.grouping = match state.grouping {
                    AgentsOverviewGrouping::Project => AgentsOverviewGrouping::Status,
                    AgentsOverviewGrouping::Status => AgentsOverviewGrouping::Model,
                    AgentsOverviewGrouping::Model => AgentsOverviewGrouping::Recent,
                    AgentsOverviewGrouping::Recent => AgentsOverviewGrouping::Project,
                };
                state.scroll = 0;
                self.app_event_tx
                    .send(AppEvent::PersistAgentsOverviewGrouping(state.grouping));
            }
            New => {
                if let Some(backend) = self.active_backend {
                    self.app_event_tx.send(AppEvent::AgentsTaskDirectory(
                        TaskDirectoryRequest::Open(backend),
                    ));
                }
            }
            Fork => self.send_command(AgentsOverviewCommand::Fork(task().key.thread_id)),
            Rename => {
                let mut state = self.state();
                state.set_rename_input(
                    task().thread.name.as_deref().unwrap_or_default(),
                    &self.keymap,
                );
                state.history = None;
                state.search.clear();
                state.rename_target = Some(task().key);
            }
            Pin => {
                let thread_id = task().key.thread_id;
                let Some(ranks) = &self.pinned_thread_ranks else {
                    unreachable!("pin command requires shared pinning");
                };
                let pinned = !ranks.contains_key(&thread_id);
                self.pin_action_pending = true;
                self.send_command(AgentsOverviewCommand::Pin(thread_id, pinned));
            }
            Stop => {
                let row = task();
                let backend = self.combined.then_some(row.key.backend);
                self.app_event_tx
                    .send(AgentsOverviewCommand::Stop(row.key.thread_id).event(backend));
            }
            Archive | Delete => {
                let action = if command == Archive {
                    AgentsOverviewAction::Archive
                } else {
                    AgentsOverviewAction::Delete
                };
                self.send_command(AgentsOverviewCommand::Confirm(task().key.thread_id, action));
            }
            Hide => self.send_command(AgentsOverviewCommand::Hide(task().key.thread_id)),
            Scope | ArchiveList | Transcript | Sides | Unload => {
                unreachable!("browser controls are routed before live commands")
            }
        }
    }
}
