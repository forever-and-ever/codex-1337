//! Dashboard for inspecting and managing the TUI's retained daemon tasks.
//! Search, rename, status filters and selection survive metadata refreshes.
//! The caller supplies rows in status, descending update time, and thread ID order.

use command_center::GuideViewport;
use std::collections::HashSet;

#[path = "thread_browser/focus.rs"]
pub(super) mod browser_focus;
#[path = "agent_center/mod.rs"]
pub(super) mod command_center;

#[path = "agents_overview_grouping.rs"]
mod grouping;

#[path = "thread_browser/grouping.rs"]
mod browser_grouping;

pub(in crate::app) use browser_grouping::history_timestamp;

use super::agents_overview_backends::AgentsOverviewCommand;
use super::agents_overview_backends::AgentsOverviewThread;
use crate::backend_id::BackendId;
pub(super) use codex_config::types::AgentsOverviewGrouping;
use grouping::model_name;

use super::agents_overview::AGENTS_OVERVIEW_VIEW_ID;
use super::agents_overview_details::AgentsOverviewDetails;
use super::agents_overview_discovery::HistorySearch;
use super::agents_overview_discovery::supports_shared_pinning;
use crate::app_event::AgentsOverviewAction;
use crate::app_event::AppEvent;
use crate::app_event_sender::AppEventSender;
use crate::bottom_pane::BottomPaneView;
use crate::bottom_pane::CancellationEvent;
use crate::bottom_pane::TextArea;
use crate::bottom_pane::ViewCompletion;
use crate::key_hint::ShortcutHint;
use crate::key_hint::is_plain_text_key_event;
use crate::keymap::KeymapContextSet;
use crate::keymap::ListAction;
use crate::keymap::RuntimeKeymap;
use crate::render::renderable::Renderable;
use crate::terminal_hyperlinks::HyperlinkLine;
use crate::terminal_hyperlinks::mark_buffer_hyperlinks;
use crate::terminal_hyperlinks::plain_hyperlink_lines;
use crate::terminal_hyperlinks::remap_wrapped_line;
use crate::terminal_hyperlinks::visible_lines;
use codex_app_server_protocol::Thread;
use codex_app_server_protocol::ThreadActiveFlag;
use codex_app_server_protocol::ThreadStatus;
use codex_protocol::ThreadId;
use codex_protocol::openai_models::ReasoningEffort;
use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use ratatui::buffer::Buffer;
use ratatui::layout::Constraint;
use ratatui::layout::Layout;
use ratatui::layout::Margin;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::text::Span;
use ratatui::widgets::Clear;
use ratatui::widgets::Paragraph;
use ratatui::widgets::Widget;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::PoisonError;
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum AgentsOverviewGroup {
    NeedsIntervention,
    Active,
    Stopped,
    Unloaded,
}

impl AgentsOverviewGroup {
    pub(super) fn for_thread(thread: &Thread) -> Self {
        match &thread.status {
            ThreadStatus::Active { active_flags }
                if active_flags.contains(&ThreadActiveFlag::WaitingOnApproval)
                    || active_flags.contains(&ThreadActiveFlag::WaitingOnUserInput) =>
            {
                Self::NeedsIntervention
            }
            ThreadStatus::Active { .. } => Self::Active,
            ThreadStatus::Idle | ThreadStatus::SystemError => Self::Stopped,
            ThreadStatus::NotLoaded => Self::Unloaded,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::NeedsIntervention => "Needs intervention",
            Self::Active => "Active",
            Self::Stopped => "Stopped",
            Self::Unloaded => "Old unloaded",
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum StopAvailability {
    Unavailable,
    Ready,
    Pending,
}

#[derive(Clone)]
pub(super) struct AgentsOverviewRow {
    pub(super) search_id: Option<uuid::Uuid>,
    pub(super) details: AgentsOverviewDetails,
    pub(super) thread: Thread,
    pub(super) key: AgentsOverviewThread,
    pub(super) directory_receipt: Option<uuid::Uuid>,
    pub(super) badge: Option<String>,
    pub(super) stale: bool,
    pub(super) stop: StopAvailability,
    pub(super) group: AgentsOverviewGroup,
    pub(super) is_current: bool,
    pub(super) unread: bool,
    pub(super) has_voice: bool,
}

fn display_title(thread: &Thread) -> &str {
    let title = thread.name.as_deref().unwrap_or(&thread.preview);
    title.trim().lines().next().unwrap_or("Untitled task")
}

#[derive(Default)]
pub(super) struct AgentsOverviewViewState {
    pub(super) browser: super::thread_browser::BrowserState,
    scroll: usize,
    page_height: usize,
    status_filter: usize,
    pub(super) show_unloaded: bool,
    help: Option<GuideViewport>,
    pub(super) input: TextArea,
    pub(super) vim_enabled: bool,
    pub(super) refresh_failed: bool,
    pub(super) loading: bool,
    pub(super) has_more: bool,
    show_more_selected: bool,
    pub(super) connection_notice: Option<&'static str>,
    pub(super) removal: Option<super::turn_submissions::OverviewRemoval>,
    pub(super) server_version_notice: Option<String>,
    pub(super) search: String,
    pub(super) history: Option<HistorySearch>,
    browse_selection: Option<AgentsOverviewThread>,
    searching: bool,
    pub(super) grouping: AgentsOverviewGrouping,
    pub(super) rename_target: Option<AgentsOverviewThread>,
    pub(super) combined: bool,
    pub(super) opening: Option<AgentsOverviewThread>,
    // The picker can finish this retained view when it selects the already active session.
    pub(super) completion: Option<ViewCompletion>,
}

impl AgentsOverviewViewState {
    pub(super) fn set_rename_input(&mut self, text: &str, keymap: &RuntimeKeymap) {
        let mut input = TextArea::new_single_line();
        input.set_keymap_bindings(keymap);
        input.set_vim_enabled(self.vim_enabled);
        input.set_text_clearing_elements(text);
        input.set_cursor(input.text().len());
        input.enter_vim_insert_mode();
        self.input = input;
    }

    pub(super) fn restart_history_search(&mut self) {
        self.history = (self.browser.entry.history_action().is_none()
            && !self.search.is_empty()
            && (self.connection_notice.is_none() || self.combined))
            .then(|| HistorySearch {
                id: uuid::Uuid::new_v4(),
                target: self.history.as_ref().map_or(10, |search| search.target),
                ..Default::default()
            });
    }

    pub(super) fn reset_backend(&mut self) {
        self.help = None;
        self.input.set_text_clearing_elements("");
        self.rename_target = None;
        self.history = None;
        self.search.clear();
        self.searching = false;
        self.connection_notice = None;
        self.opening = None;
        self.loading = false;
        self.refresh_failed = false;
        self.has_more = false;
        self.removal = None;
        self.server_version_notice = None;
    }

    fn current_row(&self, row: &AgentsOverviewRow) -> bool {
        row.search_id.is_none()
            || row.search_id == self.history.as_ref().map(|search| search.id)
            || self.rename_target == Some(row.key)
    }

    fn in_selected_tab(&self, row: &AgentsOverviewRow) -> bool {
        self.current_row(row)
            && (self.rename_target == Some(row.key)
                || self.browsing_history()
                || command_center::TASK_FILTERS[self.status_filter]
                    .is_none_or(|group| group == row.group))
    }

    fn hidden_unloaded(&self, row: &AgentsOverviewRow) -> bool {
        !self.show_unloaded
            && row.group == AgentsOverviewGroup::Unloaded
            && self.rename_target != Some(row.key)
            && !self.browsing_history()
    }

    fn browsing_history(&self) -> bool {
        self.browser.entry.history_action().is_some()
    }

    fn more_available(&self) -> bool {
        self.connection_notice.is_none()
            && self
                .history
                .as_ref()
                .map_or(self.has_more && !self.searching, |search| {
                    search.cursor.has_more()
                })
    }

    pub(super) fn editing_metadata(&self) -> bool {
        self.searching || self.rename_target.is_some()
    }
}

struct TaskList {
    indices: Vec<usize>,
    show_unloaded: bool,
}

impl TaskList {
    fn includes_row(&self, state: &AgentsOverviewViewState, row: &AgentsOverviewRow) -> bool {
        (self.show_unloaded || !state.hidden_unloaded(row)) && state.current_row(row)
    }
}

pub(super) struct AgentsOverviewView {
    use_theme_colors: bool,
    pub(super) rows: Vec<AgentsOverviewRow>,
    pub(super) browser_page: super::thread_browser::inventory::BrowserPageState,
    pub(super) history_density: codex_config::types::SessionPickerViewMode,
    pub(super) pinned_thread_ranks: Option<HashMap<ThreadId, usize>>,
    pub(super) pin_action_pending: bool,
    pub(super) can_return_to_chat: bool,
    pub(super) active_backend: Option<BackendId>,
    pub(super) combined: bool,
    pub(super) observer_status: Vec<String>,
    pub(super) observers_more: bool,
    selected: usize,
    state: Arc<Mutex<AgentsOverviewViewState>>,
    app_event_tx: AppEventSender,
    keymap: RuntimeKeymap,
}

impl AgentsOverviewView {
    pub(super) fn new(
        rows: Vec<AgentsOverviewRow>,
        selection: Option<AgentsOverviewThread>,
        observers_more: bool,
        use_theme_colors: bool,
        app_event_tx: AppEventSender,
        keymap: RuntimeKeymap,
        state: Arc<Mutex<AgentsOverviewViewState>>,
    ) -> Self {
        let selected = state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .rename_target
            .and_then(|key| rows.iter().position(|row| row.key == key))
            .or_else(|| selection.and_then(|key| rows.iter().position(|row| row.key == key)))
            .or_else(|| rows.iter().position(|row| row.is_current))
            .unwrap_or(rows.len());

        {
            let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
            let vim_enabled = state.vim_enabled;
            if state.rename_target.is_some() {
                state.input.set_keymap_bindings(&keymap);
                if state.input.is_vim_enabled() != vim_enabled {
                    state.input.set_vim_enabled(vim_enabled);
                    state.input.enter_vim_insert_mode();
                }
            }
        }
        let mut view = Self {
            keymap,
            use_theme_colors,
            rows,
            browser_page: Default::default(),
            history_density: Default::default(),
            pinned_thread_ranks: None,
            pin_action_pending: false,
            can_return_to_chat: false,
            active_backend: None,
            combined: false,
            observer_status: Vec::new(),
            observers_more,
            selected,
            state,
            app_event_tx,
        };
        let retain_more = selection.is_none() && view.state().show_more_selected;
        if retain_more {
            view.selected = usize::MAX;
        }
        view.state().completion = None;
        if !retain_more || !view.state().browsing_history() {
            view.reconcile_command_center_selection();
        }
        view
    }

    pub(super) fn thread_keys(&self) -> Vec<AgentsOverviewThread> {
        self.rows.iter().map(|row| row.key).collect()
    }

    #[cfg(test)]
    pub(super) fn thread_ids(&self) -> Vec<ThreadId> {
        self.rows.iter().map(|row| row.key.thread_id).collect()
    }

    pub(super) fn selection_after_removal(
        &self,
        owner: BackendId,
        removed: &std::collections::HashSet<ThreadId>,
    ) -> Option<AgentsOverviewThread> {
        let visible = self.visible_indices();
        let position = visible.iter().position(|index| *index == self.selected)?;
        visible[position..]
            .iter()
            .chain(visible[..position].iter().rev())
            .map(|index| self.rows[*index].key)
            .find(|key| key.backend != owner || !removed.contains(&key.thread_id))
    }

    fn title_style(&self, thread_id: ThreadId) -> Style {
        if self.use_theme_colors {
            Style::default().fg(crate::thread_color::thread_color(thread_id))
        } else {
            Style::default()
        }
    }

    fn state(&self) -> MutexGuard<'_, AgentsOverviewViewState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn owns_row(&self, row: &AgentsOverviewRow) -> bool {
        self.active_backend
            .is_none_or(|backend| backend == row.key.backend)
    }

    fn send_command(&self, command: AgentsOverviewCommand) {
        let backend = self.active_backend.filter(|_| self.combined);
        self.app_event_tx.send(command.event(backend));
    }

    fn move_selection(&mut self, forward: bool) {
        if self.state().rename_target.is_some() {
            return;
        }
        let visible = self.selectable_indices();
        if visible.is_empty() {
            return;
        }
        let current = visible
            .iter()
            .position(|index| *index == self.selected)
            .unwrap_or(0);
        self.selected = if forward {
            visible[(current + 1) % visible.len()]
        } else {
            visible[current.checked_sub(1).unwrap_or(visible.len() - 1)]
        };
        self.state().show_more_selected = self.selected == usize::MAX;
    }

    /// Search pages have already been matched before merging. Keep a bounded
    /// fallback page: a live hit can disappear after the cursor has passed it.
    pub(super) fn retained_search_ids(&self, owner: BackendId) -> HashSet<ThreadId> {
        let state = self.state();
        let mut reserve = state.history.as_ref().map_or(0, |search| search.target);
        let mut retained = HashSet::new();
        for row in &self.rows {
            if row.key.backend != owner || row.search_id.is_none() || !state.in_selected_tab(row) {
                continue;
            }
            if state.hidden_unloaded(row) {
                if reserve == 0 {
                    continue;
                }
                reserve -= 1;
            }
            retained.insert(row.key.thread_id);
        }
        retained
    }

    pub(super) fn load_search_matches(&self, additional: usize) {
        if self.state().history.is_none() {
            return;
        }
        let visible = self.visible_indices().len();
        let mut state = self.state();
        if (state.more_available() || self.observers_more)
            && let Some(search) = &mut state.history
            && !search.loading
        {
            if additional > 0 {
                search.target = visible + additional;
                search.failed = false;
            }
            if (search.failed && !self.observers_more) || visible >= search.target {
                return;
            }
            search.loading = true;
            self.app_event_tx.send(AppEvent::SearchAgentsOverview(
                search.id,
                search.target - visible,
            ));
        }
    }

    fn edit_input(&mut self, edit: impl FnOnce(&mut String)) -> bool {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let searching = state.searching;
        if searching {
            edit(&mut state.search);
            let browsing_history = state.browser.entry.history_action().is_some();
            if browsing_history {
                self.app_event_tx.send(AppEvent::ThreadBrowser(
                    super::thread_browser::BrowserCommand::SearchChanged,
                ));
            } else {
                state.restart_history_search();
            }
        }
        drop(state);
        if searching {
            self.load_search_matches(/*additional*/ 10);
            self.state().show_more_selected = false;
            self.selected = self
                .selectable_indices()
                .first()
                .copied()
                .unwrap_or(usize::MAX);
        }
        true
    }

    fn status(row: &AgentsOverviewRow) -> (&'static str, Span<'static>) {
        let label = match row.group {
            AgentsOverviewGroup::NeedsIntervention => "Needs input",
            AgentsOverviewGroup::Stopped if row.thread.status == ThreadStatus::SystemError => {
                "Error"
            }
            AgentsOverviewGroup::Unloaded => "Unloaded",
            group => group.label(),
        };
        (label, crate::agent_status::marker(Some(&row.thread.status)))
    }

    fn render_details(&self, area: Rect, buf: &mut Buffer, indices: &[usize]) {
        let Some(row) = self
            .rows
            .get(self.selected)
            .filter(|_| indices.contains(&self.selected))
        else {
            return;
        };
        let (status, dot) = Self::status(row);
        let width = usize::from(area.width);
        let model = crate::line_truncation::truncate_line_with_ellipsis_if_overflow(
            Line::from(vec![
                "Model: ".dim(),
                model_name(&row.thread).to_string().into(),
            ]),
            width,
        );
        let reasoning = crate::line_truncation::truncate_line_with_ellipsis_if_overflow(
            Line::from(vec![
                "Reasoning: ".dim(),
                row.thread
                    .reasoning_effort
                    .as_ref()
                    .map_or("Unknown", ReasoningEffort::as_str)
                    .to_string()
                    .into(),
            ]),
            width,
        );
        let mut lines = vec![
            Line::from("Task details".bold()),
            Line::default(),
            crate::line_truncation::truncate_line_with_ellipsis_if_overflow(
                Line::from(Span::styled(
                    display_title(&row.thread).to_owned(),
                    self.title_style(row.key.thread_id).bold(),
                )),
                width,
            ),
            Line::from(vec![dot, " ".into(), status.into()]),
            Line::default(),
            model,
            reasoning,
            Line::default(),
            Line::from("Project".dim()),
            Line::from(row.thread.cwd.to_string()),
        ];
        lines.extend(row.details.usage_lines.clone());
        if let Some(branch) = row
            .thread
            .git_info
            .as_ref()
            .and_then(|git| git.branch.as_ref())
        {
            lines.push(Line::default());
            lines.push("Branch".dim().into());
            lines.push(branch.clone().into());
        }
        // Keep destinations attached to their text through wrapping and clipping.
        let wrap = |lines: Vec<HyperlinkLine>| {
            lines
                .into_iter()
                .flat_map(|line| {
                    let wrapped = crate::wrapping::word_wrap_lines([line.line.clone()], width);
                    remap_wrapped_line(&line, wrapped)
                })
                .collect::<Vec<_>>()
        };
        let preview = super::agents_overview_details::preview_markdown(
            row.details
                .latest_prompt
                .as_deref()
                .unwrap_or(&row.thread.preview),
        );
        let prompt_start = crate::wrapping::word_wrap_lines(lines.clone(), width).len();
        lines.extend([Line::default(), Line::from("Prompt".dim())]);
        let prompt = crate::markdown_render::render_markdown_lines_with_width_and_cwd(
            match preview.as_str() {
                "" => "No prompt available.",
                preview => preview,
            },
            Some(width),
            Some(row.thread.cwd.as_path()),
        );
        let mut prompt = wrap(prompt);
        if prompt.len() > 2 {
            prompt.truncate(2);
            prompt[1] = HyperlinkLine::new("…".dim().into());
        }
        let details_start = prompt_start;
        let mut lines = wrap(plain_hyperlink_lines(lines));
        lines.extend(prompt);
        if !row.stale && (self.combined || self.state().connection_notice.is_none()) {
            let mut details = plain_hyperlink_lines(row.details.lines.clone());
            if let Some((message, cwd)) = &row.details.last_message {
                details.extend(plain_hyperlink_lines(vec![
                    Line::default(),
                    "Last message".dim().into(),
                ]));
                details.extend(
                    crate::markdown_render::render_markdown_lines_with_width_and_cwd(
                        &crate::markdown::normalize_markdown_for_rendering(message),
                        Some(width),
                        Some(cwd.as_path()),
                    ),
                );
            }
            let mut details = wrap(details);
            if !row.details.usage_lines.is_empty()
                && details.len() > usize::from(area.height).saturating_sub(lines.len())
            {
                // Activity and usage take precedence over repeating the original prompt.
                lines.truncate(prompt_start);
            }
            let available = usize::from(area.height).saturating_sub(lines.len());
            if details.len() > available {
                details.truncate(available);
                if let Some(last) = details.last_mut() {
                    *last = HyperlinkLine::new("…".dim().into());
                }
            }
            lines.splice(details_start..details_start, details);
        }
        Paragraph::new(visible_lines(lines.clone())).render(area, buf);
        mark_buffer_hyperlinks(buf, area, &lines, /*scroll_rows*/ 0);
    }
}

impl BottomPaneView for AgentsOverviewView {
    fn cancel_vim_count(&mut self) {
        self.state().input.cancel_vim_count();
    }

    fn view_id(&self) -> Option<&'static str> {
        Some(AGENTS_OVERVIEW_VIEW_ID)
    }

    fn selected_index(&self) -> Option<usize> {
        Some(self.selected)
    }

    fn keymap_contexts(&self) -> KeymapContextSet {
        self.state().center_keymap_contexts()
    }

    fn completion(&self) -> Option<ViewCompletion> {
        self.state().completion
    }

    fn is_complete(&self) -> bool {
        self.completion().is_some()
    }

    fn prefer_esc_to_handle_key_event(&self) -> bool {
        true
    }

    fn on_ctrl_c(&mut self) -> CancellationEvent {
        self.cancel_center()
    }

    fn handle_paste(&mut self, pasted: String) -> bool {
        if self.state().rename_target.is_some() {
            self.state()
                .input
                .insert_str(&crate::history_cell::sanitize_user_text(pasted.into()));
            return true;
        }
        if self.state().editing_metadata() {
            return self.edit_input(|input| {
                input.push_str(&crate::history_cell::sanitize_user_text(pasted.into()))
            });
        }
        false
    }

    fn handle_key_event(&mut self, key: KeyEvent) {
        self.handle_center_key(key);
    }
}
