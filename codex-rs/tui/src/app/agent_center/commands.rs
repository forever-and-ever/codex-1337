//! Effective Agents shortcuts in dispatch priority, independent of presentation.

use super::AgentsOverviewGrouping;
use super::AgentsOverviewRow;
use super::AgentsOverviewView;
use super::AgentsOverviewViewState;
use super::SectionDirection;
use super::StopAvailability;
use super::supports_shared_pinning;
use crate::app::turn_submissions::OverviewRemoval;
use crate::key_hint;
use crate::key_hint::KeyBinding;
use crate::key_hint::KeyBindingListExt;
use crate::key_hint::ShortcutHint;
use crate::key_hint::is_plain_text_key_event;
use crate::keymap::KeymapActionId;
use crate::keymap::KeymapContext;
use crate::keymap::KeymapContextSet;
use crate::keymap::ListAction;
use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::KeyEventKind;

use crate::app::thread_browser::BrowserCommand;
use crate::app::thread_browser::HistoryAction;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::app) enum Mode {
    Browse,
    History,
    Search,
    Rename,
    Guide,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Command {
    Move(ListAction),
    Section(SectionDirection),
    Activate,
    Cancel,
    Quit,
    Guide,
    Filter(SectionDirection),
    Erase,
    Search,
    Group,
    New,
    Resume,
    Scope,
    ArchiveList,
    Transcript,
    MoreInDirectory,
    ToggleUnloaded,
    Fork,
    Rename,
    Pin,
    Stop,
    Archive,
    Hide,
    Delete,
}

use Command::Activate;
use Command::Archive;
use Command::ArchiveList;
use Command::Cancel;
use Command::Delete;
use Command::Erase;
use Command::Filter;
use Command::Fork;
use Command::Group;
use Command::Guide;
use Command::Hide;
use Command::MoreInDirectory;
use Command::Move;
use Command::New;
use Command::Pin;
use Command::Quit;
use Command::Rename;
use Command::Resume;
use Command::Scope;
use Command::Search;
use Command::Section;
use Command::Stop;
use Command::ToggleUnloaded;
use Command::Transcript;
use KeymapContext::Agents;
use KeymapContext::List;
use ListAction::JumpBottom;
use ListAction::JumpTop;
use ListAction::MoveDown;
use ListAction::MoveUp;
use ListAction::PageDown;
use ListAction::PageUp;
use SectionDirection::Next;
use SectionDirection::Previous;

macro_rules! configured {
    ($($context:ident: $($action:ident => $command:expr),+);+ $(;)?) => {
        [$( $( (KeymapActionId { context: $context, action: stringify!($action) }, $command), )+ )+]
    };
}

const CONFIGURED: &[(KeymapActionId, Command)] = &configured! {
    Agents: search => Search, toggle_grouping => Group,
    next_group => Section(Next), previous_group => Section(Previous),
    new_task => New, resume => Resume, fork => Fork, rename => Rename,
    toggle_pin => Pin, stop => Stop, archive => Archive, hide => Hide, delete => Delete;
    List: cancel => Cancel, accept => Activate, move_right => Activate,
    move_up => Move(MoveUp), move_down => Move(MoveDown),
    page_up => Move(PageUp), page_down => Move(PageDown),
    jump_top => Move(JumpTop), jump_bottom => Move(JumpBottom);
};

#[derive(Clone, Copy)]
pub(super) struct Captions {
    pub(super) short: &'static str,
    pub(super) long: &'static str,
}

enum Selection<'a> {
    Empty,
    More {
        ready: bool,
    },
    Task {
        row: &'a AgentsOverviewRow,
        access: TaskAccess,
    },
}

enum TaskAccess {
    Unavailable,
    OpenForeign,
    Manage,
}

impl<'a> Selection<'a> {
    fn manageable(&self) -> Option<&'a AgentsOverviewRow> {
        match self {
            Self::Task {
                row,
                access: TaskAccess::Manage,
            } => Some(row),
            _ => None,
        }
    }
}

pub(super) struct ResolvedCommand {
    pub(super) command: Command,
    pub(super) captions: Option<Captions>,
    direct: Vec<KeyBinding>,
    pub(super) hints: Vec<ShortcutHint>,
}

impl ResolvedCommand {
    pub(super) fn matches(&self, key: KeyEvent) -> bool {
        self.direct.is_pressed(key)
    }
}

impl Mode {
    pub(super) fn is_browse(self) -> bool {
        matches!(self, Self::Browse | Self::History)
    }

    fn admits(self, id: KeymapActionId, command: Command) -> bool {
        match self {
            Self::Browse => true,
            Self::History => matches!(
                command,
                Move(_) | Activate | Cancel | Search | Group | Resume | Fork | Archive
            ),
            Self::Search => {
                matches!(command, Move(_) | Section(_) | Search | Cancel)
                    || (command == Activate && id.action == "accept")
            }
            Self::Rename => command == Cancel || (command == Activate && id.action == "accept"),
            Self::Guide => matches!(command, Move(_) | Cancel),
        }
    }

    pub(in crate::app) fn allows_chord(self, id: KeymapActionId, prefix: KeyBinding) -> bool {
        prefix != key_hint::ctrl(KeyCode::Char('c'))
            && (!matches!(id.context, Agents | List)
                || (!self.reserves_editor_prefix(prefix)
                    && CONFIGURED
                        .iter()
                        .any(|&(candidate, command)| candidate == id && self.admits(id, command))))
    }

    fn reserves_editor_prefix(self, prefix: KeyBinding) -> bool {
        let (code, modifiers) = prefix.parts();
        let event = KeyEvent::new(code, modifiers);
        (matches!(self, Self::Search | Self::Rename) && is_plain_text_key_event(event))
            || (self == Self::Search && key_hint::plain(KeyCode::Backspace).is_press(event))
    }
}

impl AgentsOverviewViewState {
    pub(super) fn browse_mode(&self) -> Mode {
        if self.browsing_history() {
            Mode::History
        } else {
            Mode::Browse
        }
    }

    pub(in crate::app) fn command_mode(&self) -> Mode {
        if self.help.is_some() {
            Mode::Guide
        } else if self.rename_target.is_some() {
            Mode::Rename
        } else if self.searching {
            Mode::Search
        } else {
            self.browse_mode()
        }
    }

    pub(in crate::app::agents_overview_view) fn center_keymap_contexts(&self) -> KeymapContextSet {
        if self.rename_target.is_some() {
            let contexts = KeymapContextSet::new(self.input.keymap_context());
            if self.input.is_vim_operator_pending() {
                contexts
            } else {
                contexts.with(List)
            }
        } else {
            KeymapContextSet::new(List).with(Agents)
        }
    }
}

impl AgentsOverviewView {
    pub(super) fn send_browser(&self, command: BrowserCommand) {
        self.app_event_tx
            .send(crate::app_event::AppEvent::ThreadBrowser(command));
    }

    pub(super) fn route_browser_command(
        &self,
        command: Command,
        mode: Mode,
        kind: KeyEventKind,
    ) -> bool {
        let state = self.state();
        let history = state.browsing_history();
        if kind != KeyEventKind::Press
            && (command == MoreInDirectory || (history && !matches!(command, Move(_) | Erase)))
        {
            return true;
        }
        let key = || self.rows[self.selected].key;
        let request = match command {
            Cancel if mode == Mode::History => BrowserCommand::StartFresh,
            Activate if history && self.selected == usize::MAX => BrowserCommand::More,
            Activate if history && state.browser.archived => BrowserCommand::Restore(key()),
            Activate if history => BrowserCommand::Activate(key()),
            Archive if history => BrowserCommand::Restore(key()),
            Fork if history => BrowserCommand::Fork(key()),
            Group if history => BrowserCommand::ToggleSort,
            Resume if history => BrowserCommand::ShowLive,
            Scope => BrowserCommand::ToggleScope,
            ArchiveList => BrowserCommand::ToggleArchive,
            Transcript => BrowserCommand::Preview(key()),
            MoreInDirectory => BrowserCommand::More,
            _ => return false,
        };
        self.send_browser(request);
        true
    }

    pub(super) fn show_more_available(&self, state: &AgentsOverviewViewState) -> bool {
        if state.browsing_history() {
            self.browser_page.more
                || self.browser_page.failed
                || (self.browser_page.loading && state.show_more_selected)
        } else {
            state.more_available()
                || (self.observers_more && (!state.searching || state.history.is_some()))
        }
    }

    fn command_selection<'a>(
        &'a self,
        state: &AgentsOverviewViewState,
        indices: &[usize],
    ) -> Selection<'a> {
        let online = state.connection_notice.is_none();
        let busy = state
            .removal
            .is_some_and(OverviewRemoval::blocks_navigation)
            || state.opening.is_some();
        if self.selected == usize::MAX && indices.last() == Some(&usize::MAX) {
            let ready = !busy
                && if state.browsing_history() {
                    !self.browser_page.loading
                } else if let Some(search) = &state.history {
                    !search.loading
                } else {
                    !state.searching && !state.loading
                };
            return Selection::More { ready };
        }
        let Some(row) = self
            .rows
            .get(self.selected)
            .filter(|_| indices.contains(&self.selected))
        else {
            return Selection::Empty;
        };
        let owned = self.owns_row(row);
        let access = if busy
            || state
                .browser
                .action
                .is_some_and(|action| action.key() == row.key)
            || row.stale
            || row.stop == StopAvailability::Pending
            || (owned
                && (!online
                    || state
                        .removal
                        .is_some_and(|removal| !removal.permits(&row.thread))))
        {
            TaskAccess::Unavailable
        } else if owned {
            TaskAccess::Manage
        } else {
            TaskAccess::OpenForeign
        };
        Selection::Task { row, access }
    }

    fn captions(
        &self,
        command: Command,
        mode: Mode,
        state: &AgentsOverviewViewState,
        selection: &Selection<'_>,
        has_entries: bool,
    ) -> Option<Captions> {
        let available = state.connection_notice.is_none()
            && !state
                .removal
                .is_some_and(OverviewRemoval::blocks_navigation)
            && state.opening.is_none();
        let global_task_action = match selection {
            Selection::Empty | Selection::More { .. } => available,
            Selection::Task { access, .. } => matches!(access, TaskAccess::Manage),
        };
        let manageable = selection.manageable();
        let history = state.browser.entry.history_action();
        let accessible = matches!(
            selection,
            Selection::Task {
                access: TaskAccess::Manage | TaskAccess::OpenForeign,
                ..
            }
        );
        let (short, long) = match command {
            Guide | Cancel if mode == Mode::Guide => ("back", "Close guide"),
            Guide => ("all shortcuts", "All shortcuts"),
            Cancel if matches!(mode, Mode::Search | Mode::Rename) => ("cancel", "Cancel"),
            Cancel if mode == Mode::History => ("back", "Leave history"),
            Cancel if self.can_return_to_chat => ("back", "Back to chat"),
            Quit => ("quit", "Quit"),
            Move(action) if has_entries || mode == Mode::Guide => match action {
                MoveUp => (
                    if mode == Mode::Guide {
                        "scroll"
                    } else {
                        "move"
                    },
                    "Up",
                ),
                MoveDown => (
                    if mode == Mode::Guide {
                        "scroll"
                    } else {
                        "move"
                    },
                    "Down",
                ),
                PageUp => ("page", "Page up"),
                PageDown => ("page", "Page down"),
                JumpTop => ("first/last", "First"),
                JumpBottom => ("first/last", "Last"),
                _ => unreachable!("non-navigation list action in Agents inventory"),
            },
            Section(direction)
                if has_entries
                    && history.is_none()
                    && state.grouping != AgentsOverviewGrouping::Recent =>
            {
                (
                    "jump group",
                    match direction {
                        Next => "Next group",
                        Previous => "Previous group",
                    },
                )
            }
            Activate if mode == Mode::Rename => {
                if manageable.is_none() || state.input.text().trim().is_empty() {
                    return None;
                }
                ("save rename", "Save rename")
            }
            Activate => match selection {
                Selection::More { ready: true } => ("show more", "Show more"),
                _ if history.is_some() => match history {
                    Some(HistoryAction::Resume) if accessible && state.browser.archived => {
                        ("restore", "Restore archived task")
                    }
                    Some(HistoryAction::Resume) if accessible => ("resume", "Resume selected task"),
                    Some(HistoryAction::Fork) if manageable.is_some() => {
                        ("fork", "Fork selected task")
                    }
                    _ => return None,
                },
                Selection::Task {
                    access: TaskAccess::OpenForeign,
                    ..
                } => ("open to manage", "Open to manage"),
                Selection::Task {
                    access: TaskAccess::Manage,
                    ..
                } => ("open", "Open"),
                _ => return None,
            },
            Filter(direction) => (
                "filter",
                match direction {
                    Next => "Next status filter",
                    Previous => "Previous status filter",
                },
            ),
            ToggleUnloaded if state.show_unloaded => ("hide old unloaded", "Hide old unloaded"),
            ToggleUnloaded => ("show old unloaded", "Show old unloaded"),
            Erase => ("erase", "Erase character"),
            Search if mode == Mode::Search => ("exit search", "Exit search"),
            Search => ("search", "Search"),
            Group if history.is_some() => ("sort", "Change chronological order"),
            Group => ("group", "Change grouping"),

            New if available => ("new", "New task"),
            Resume if available && history.is_some() && state.browser.shared => {
                ("agents", "Show live tasks")
            }
            Resume if global_task_action && history.is_none() => ("resume", "Resume"),
            Scope if state.browser.directory.is_some() => {
                if state.browser.entry.show_all() {
                    ("this directory", "Show only this directory")
                } else {
                    ("all dirs", "Show all directories")
                }
            }
            ArchiveList if history == Some(HistoryAction::Resume) => {
                if state.browser.archived {
                    ("unarchived", "Browse unarchived tasks")
                } else {
                    ("archived", "Browse archived tasks")
                }
            }
            Transcript if accessible => ("transcript", "Read selected transcript"),
            MoreInDirectory
                if !self.browser_page.loading
                    && (self.browser_page.more || self.browser_page.failed) =>
            {
                if self.browser_page.failed {
                    ("retry here", "Retry loading tasks in this directory")
                } else {
                    ("more here", "Show more tasks in this directory")
                }
            }
            Fork if manageable.is_some()
                && !state.browser.archived
                && history != Some(HistoryAction::Fork) =>
            {
                ("fork", "Fork")
            }
            Rename if manageable.is_some() => ("rename", "Rename"),
            Pin if !self.pin_action_pending
                && self.pinned_thread_ranks.is_some()
                && manageable.is_some_and(|row| supports_shared_pinning(&row.thread.source)) =>
            {
                ("pin/unpin", "Pin/unpin")
            }
            Stop if matches!(selection, Selection::Task {
                row,
                access: TaskAccess::Manage | TaskAccess::OpenForeign,
            } if row.stop == StopAvailability::Ready) =>
            {
                ("stop", "Stop")
            }
            Archive if accessible && history.is_some() && state.browser.archived => {
                ("restore", "Restore archived task")
            }
            Archive if history.is_none() && manageable.is_some() && state.removal.is_none() => {
                ("archive", "Archive")
            }
            Hide if manageable.is_some() => ("hide", "Hide"),
            Delete if manageable.is_some() && state.removal.is_none() => ("delete", "Delete"),
            _ => return None,
        };
        Some(Captions { short, long })
    }

    pub(super) fn resolved_commands(
        &self,
        mode: Mode,
        state: &AgentsOverviewViewState,
        indices: &[usize],
    ) -> Vec<ResolvedCommand> {
        let selection = self.command_selection(state, indices);
        let mut entries = Vec::<ResolvedCommand>::new();
        let ctrl_c = key_hint::ctrl(KeyCode::Char('c'));
        let editor_takes = |key: KeyEvent, command| match mode {
            Mode::Rename => {
                state.input.should_handle_vim_insert_escape(key)
                    || state.input.is_vim_operator_pending()
                    || (command != Cancel && is_plain_text_key_event(key))
            }
            Mode::Search => command != Cancel && is_plain_text_key_event(key),
            _ => false,
        };
        let chords = &self.keymap.chords;
        let contexts = state.center_keymap_contexts();
        let allows = |action, prefix| mode.allows_chord(action, prefix);
        let captured = |event| {
            chords.bindings.iter().any(|binding| {
                contexts.contains_action(binding.action)
                    && allows(binding.action, binding.chord.prefix)
                    && crate::keymap::chord_stroke_matches(binding.chord.prefix, event)
            })
        };
        let mut push = |command, source, direct: Vec<KeyBinding>, hints: Vec<ShortcutHint>| {
            let direct: Vec<_> = direct
                .into_iter()
                .filter(|binding| {
                    let (code, modifiers) = binding.parts();
                    let event = KeyEvent::new(code, modifiers);
                    !entries.iter().any(|entry| entry.matches(event))
                        && (ctrl_c.is_press(event)
                            || (!editor_takes(event, command) && !captured(event)))
                })
                .collect();
            let hints = hints
                .into_iter()
                .filter(|hint| match hint {
                    ShortcutHint::Single(binding) => {
                        let (code, modifiers) = binding.parts();
                        direct.is_pressed(KeyEvent::new(code, modifiers))
                    }
                    ShortcutHint::Chord { prefix, completion } => {
                        let (code, modifiers) = completion.parts();
                        let event = KeyEvent::new(code, modifiers);
                        let (code, modifiers) = prefix.parts();
                        !editor_takes(KeyEvent::new(code, modifiers), command)
                            && !key_hint::plain(KeyCode::Esc).is_press(event)
                            && chords
                                .binding_for_completion(*prefix, event, contexts, allows)
                                .is_some_and(|binding| Some(binding.action) == source)
                    }
                })
                .collect();
            entries.push(ResolvedCommand {
                command,
                captions: self.captions(command, mode, state, &selection, !indices.is_empty()),
                direct,
                hints,
            });
        };
        let control = if matches!(mode, Mode::Search | Mode::Rename | Mode::Guide) {
            Cancel
        } else {
            Quit
        };
        push(control, None, vec![ctrl_c], vec![ctrl_c.into()]);
        if mode == Mode::Search {
            let erase = key_hint::plain(KeyCode::Backspace);
            push(Erase, None, vec![erase], vec![erase.into()]);
        }
        for &(id, command) in CONFIGURED
            .iter()
            .filter(|&&(id, command)| mode.admits(id, command))
        {
            let Some(bindings) = crate::keymap::bindings_for_action(
                &self.keymap,
                id.context.config_name(),
                id.action,
            ) else {
                unreachable!("Agents shortcut inventory must refer to a runtime keymap action");
            };
            let primary = if id.context == Agents {
                self.keymap.agents.primary_hint(id.action, bindings)
            } else {
                chords.primary_hint(id, bindings)
            };
            let hints = primary
                .into_iter()
                .chain(
                    crate::keymap::user_bindings(bindings)
                        .iter()
                        .copied()
                        .map(ShortcutHint::Single),
                )
                .chain(
                    chords
                        .bindings
                        .iter()
                        .filter(|binding| binding.action == id)
                        .map(|binding| ShortcutHint::Chord {
                            prefix: binding.chord.prefix,
                            completion: binding.chord.completion,
                        }),
                )
                .collect();
            push(command, Some(id), bindings.to_vec(), hints);
        }
        let browse = state.browse_mode();
        if mode.is_browse()
            || mode == Mode::Guide
            || (mode == Mode::Search && browse == Mode::History)
        {
            let question = [
                key_hint::plain(KeyCode::Char('?')),
                key_hint::shift(KeyCode::Char('?')),
            ];
            let fixed_available = |binding: KeyBinding| {
                let (code, modifiers) = binding.parts();
                let event = KeyEvent::new(code, modifiers);
                !CONFIGURED.iter().any(|&(id, command)| {
                    browse.admits(id, command)
                        && crate::keymap::bindings_for_action(
                            &self.keymap,
                            id.context.config_name(),
                            id.action,
                        )
                        .is_some_and(|bindings| bindings.is_pressed(event))
                }) && !chords.bindings.iter().any(|binding| {
                    browse.allows_chord(binding.action, binding.chord.prefix)
                        && matches!(binding.action.context, Agents | List)
                        && binding.chord.prefix.is_press(event)
                })
            };
            let mut function_keys = (1..=12)
                .map(|n| key_hint::plain(KeyCode::F(n)))
                .filter(|&binding| fixed_available(binding));
            if mode.is_browse() || mode == Mode::Guide {
                if question.into_iter().all(fixed_available) {
                    push(Guide, None, question.to_vec(), vec![question[0].into()]);
                } else if let Some(fallback) = function_keys.next() {
                    push(Guide, None, vec![fallback], vec![fallback.into()]);
                }
            }
            let mut fixed = |command, binding| {
                if self
                    .captions(command, mode, state, &selection, !indices.is_empty())
                    .is_none()
                {
                    return;
                }
                let key = if fixed_available(binding) {
                    Some(binding)
                } else {
                    function_keys.next()
                };
                if let Some(key) = key {
                    push(command, None, vec![key], vec![key.into()]);
                }
            };
            match mode {
                Mode::Browse => {
                    fixed(ToggleUnloaded, key_hint::plain(KeyCode::Char('u')));
                    if state.browser.directory.is_some() {
                        fixed(MoreInDirectory, key_hint::ctrl(KeyCode::Char('g')));
                    }
                }
                Mode::History => {
                    fixed(Scope, key_hint::plain(KeyCode::Tab));
                    fixed(ArchiveList, key_hint::ctrl(KeyCode::Char('u')));
                    fixed(Transcript, key_hint::ctrl(KeyCode::Char('t')));
                }
                Mode::Search if browse == Mode::History => {
                    fixed(Transcript, key_hint::ctrl(KeyCode::Char('t')));
                }
                _ => {}
            }
            if mode == Mode::Browse {
                for (direction, binding) in [
                    (Next, key_hint::plain(KeyCode::Tab)),
                    (Previous, key_hint::shift(KeyCode::Tab)),
                ] {
                    if fixed_available(binding) {
                        push(Filter(direction), None, vec![binding], vec![binding.into()]);
                    }
                }
            } else if mode == Mode::Guide {
                for (command, binding) in [
                    (Move(MoveUp), key_hint::plain(KeyCode::Up)),
                    (Move(MoveDown), key_hint::plain(KeyCode::Down)),
                ] {
                    push(command, None, vec![binding], vec![binding.into()]);
                }
            }
        }
        entries
    }
}
