//! Client-local navigation. Persist addresses, never process-local backend IDs.
use super::App;
use super::AppRunControl;
use super::AppServerSession;
use super::agents_overview_backends::AgentsOverviewThread;
use super::agents_overview_backends::indexed_threads;
use super::agents_overview_view::command_center::Mode;
use super::agents_overview_view::display_title;
use super::thread_browser::HistoryAction;
use crate::AppServerTarget;
use crate::backend_id::BackendId;
use crate::bottom_pane::ShortcutHud;
use crate::key_hint::KeyBinding;
use crate::keymap::KeymapContextSet;
use crate::keymap::RuntimeKeymap;
use crate::ssh_backends::SshBackends;
use crate::tui::Tui;
use codex_protocol::ThreadId;
use codex_utils_path::write_atomically;
use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::KeyEventKind;
use crossterm::event::KeyModifiers;
use serde::Deserialize;
use serde::Serialize;
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::OnceLock;
use tokio_util::task::AbortOnDropHandle;

pub(crate) const JUMP: KeyBinding = crate::key_hint::alt(KeyCode::Char('j'));
pub(crate) const MARK: KeyBinding = crate::key_hint::alt(KeyCode::Char('m'));

pub(crate) fn available(
    keymap: &RuntimeKeymap,
    contexts: KeymapContextSet,
    key: KeyBinding,
) -> bool {
    let (code, modifiers) = key.parts();
    let event = KeyEvent::new(code, modifiers);
    !keymap.has_single_binding(event, contexts)
        && !keymap.chords.bindings.iter().any(|binding| {
            contexts.contains_action(binding.action)
                && crate::keymap::chord_stroke_matches(binding.chord.prefix, event)
        })
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
enum Host {
    Local,
    Ssh(String),
    Land(String),
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct Address {
    host: Host,
    thread: ThreadId,
}

impl Address {
    fn for_row(row: AgentsOverviewThread, hosts: &SshBackends) -> Option<Self> {
        let host = if let Some(alias) = hosts.address(row.backend) {
            if codex_app_server_client::land::active() {
                Host::Land(alias.as_str().to_owned())
            } else {
                Host::Ssh(alias.as_str().to_owned())
            }
        } else {
            match hosts.target(row.backend)? {
                AppServerTarget::Embedded | AppServerTarget::LocalDaemon { .. } => Host::Local,
                AppServerTarget::Remote { .. } => return None,
            }
        };
        Some(Self {
            host,
            thread: row.thread_id,
        })
    }

    fn resolve(&self, hosts: &SshBackends) -> Option<AgentsOverviewThread> {
        let primary = hosts.primary_id();
        let backend = match &self.host {
            Host::Local => {
                if hosts.target(primary)?.uses_remote_workspace() {
                    return None;
                }
                primary
            }
            Host::Land(_) if !codex_app_server_client::land::active() => return None,
            Host::Ssh(_) if codex_app_server_client::land::active() => return None,
            Host::Land(id) | Host::Ssh(id) => std::iter::once(primary)
                .chain(hosts.iter().map(|(backend, _)| backend))
                .find(|backend| {
                    hosts
                        .address(*backend)
                        .is_some_and(|alias| alias.as_str() == id)
                })?,
        };
        Some(AgentsOverviewThread {
            backend,
            thread_id: self.thread,
        })
    }
}

type Book = BTreeMap<char, Address>;

fn read(path: &Path) -> io::Result<Book> {
    let data = match std::fs::read(path) {
        Ok(data) => data,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Book::new()),
        Err(error) => return Err(error),
    };
    let book: Book = serde_json::from_slice(&data)?;
    if book.keys().any(|key| !key.is_ascii_lowercase())
        || book
            .iter()
            .any(|(key, address)| book.range(..*key).any(|(_, other)| address == other))
    {
        return Err(io::Error::other("invalid chat marks"));
    }
    Ok(book)
}

fn toggle(path: &Path, letter: char, target: Address) -> io::Result<Book> {
    // The separate lock survives atomic replacement. Never wait on another window.
    let lock = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(path.with_extension("lock"))?;
    lock.try_lock()?;
    let mut book = read(path)?;
    if book.remove(&letter).as_ref() != Some(&target) {
        book.retain(|_, other| *other != target);
        book.insert(letter, target);
    }
    write_atomically(path, &serde_json::to_string(&book)?)?;
    Ok(book)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Chord {
    Mark(AgentsOverviewThread),
    Jump,
}

struct Chooser {
    chord: Chord,
    page: isize,
    labels: BTreeMap<char, (Option<AgentsOverviewThread>, Arc<OnceLock<String>>)>,
    _reads: Vec<AbortOnDropHandle<()>>,
}

#[derive(Default)]
pub(super) struct ChatMarks {
    slots: BTreeMap<char, Option<AgentsOverviewThread>>,
    pending: Option<Chooser>,
}

impl ChatMarks {
    pub(super) fn pending(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn cancel(&mut self) -> bool {
        self.pending.take().is_some()
    }

    pub(super) fn letter(&self, key: AgentsOverviewThread) -> Option<char> {
        self.slots
            .iter()
            .find_map(|(&letter, &row)| (row == Some(key)).then_some(letter))
    }

    pub(super) fn on_backend(&self, backend: BackendId) -> impl Iterator<Item = ThreadId> {
        self.slots
            .values()
            .flatten()
            .filter(move |row| row.backend == backend)
            .map(|row| row.thread_id)
    }

    pub(super) fn hud(&self) -> Option<ShortcutHud> {
        let pending = self.pending.as_ref()?;
        let title = match pending.chord {
            Chord::Mark(_) => "Mark chat",
            Chord::Jump => "Jump to chat",
        };
        let entries = pending
            .labels
            .iter()
            .map(|(letter, (_, label))| {
                ShortcutHud::item(
                    letter.to_string(),
                    label.get().cloned().unwrap_or_else(|| "…".into()).into(),
                )
            })
            .collect();
        Some(ShortcutHud::dialog(
            title,
            entries,
            pending.page,
            vec![
                ShortcutHud::item("a–z", "choose letter".into()),
                ShortcutHud::item("Esc", "cancel".into()),
            ],
        ))
    }
}

impl App {
    fn apply_chat_marks(&mut self, book: Book) -> bool {
        let slots = book
            .into_iter()
            .map(|(letter, target)| (letter, target.resolve(&self.ssh_backends)))
            .collect();
        if self.chat_marks.slots == slots {
            return false;
        }
        self.chat_marks.slots = slots;
        // Closing search discards its page. Keep a marked hit without a second read.
        for id in self.chat_marks.on_backend(self.agents_overview_owner()) {
            if let Some(thread) = self.agents_overview.search_matches.remove(&id) {
                self.agents_overview.threads.insert(id, Some(thread));
            }
        }
        self.repaint_agents_overview();
        true
    }

    pub(super) fn refresh_chat_marks(&mut self) -> bool {
        read(&self.local_settings.codex_home.join("chat-marks.json"))
            .is_ok_and(|book| self.apply_chat_marks(book))
    }

    pub(super) fn refresh_marked_rows(&mut self, server: &AppServerSession) {
        if self.agents_overview_present() && !self.reconnect.offline {
            if self
                .chat_marks
                .on_backend(self.agents_overview_owner())
                .any(|id| !self.agents_overview.threads.contains_key(&id))
            {
                self.agents_overview.pin_refresh_requested = true;
                self.refresh_changed_agents_overview_threads(server);
            }
            self.refresh_agents_overview_observers(server);
        }
    }

    pub(super) fn chat_status_badge(&self) -> Option<String> {
        let host = crate::ssh_backends::ssh_alias(&self.app_server_target);
        let mark = self.current_displayed_thread_id().and_then(|thread_id| {
            let key = AgentsOverviewThread {
                backend: self.agents_overview_owner(),
                thread_id,
            };
            self.chat_marks.letter(key)
        });
        match (mark, host) {
            (None, None) => None,
            (None, Some(host)) => Some(format!("@{host}")),
            (Some(letter), None) => Some(format!("[{letter}]")),
            (Some(letter), Some(host)) => Some(format!("[{letter}] @{host}")),
        }
    }

    fn marks_enabled(&self) -> bool {
        if self.overlay.is_some() || self.reconnect.offline || self.pending_startup_thread_start {
            return false;
        }
        if let Some(mode) = self.agents_shortcut_mode() {
            return matches!(mode, Mode::Browse | Mode::Search)
                && self.agents_overview.view_state.lock().is_ok_and(|state| {
                    !state.browser.archived && state.browser.intent == HistoryAction::Resume
                });
        }
        self.chat_widget.no_modal_or_popup_active()
            && !self.transcript_view.has_active_interaction()
            && !self.chat_widget.question_card_is_focused()
            && !self.sidebar_has_focus()
    }

    fn mark_target(&self) -> Option<AgentsOverviewThread> {
        if self.agents_overview_present() {
            return self.browser_thread_selected();
        }
        let thread_id = self.current_displayed_thread_id()?;
        (self.primary_thread_id == Some(thread_id)).then(|| AgentsOverviewThread {
            backend: self.agents_overview_owner(),
            thread_id,
        })
    }

    fn mark_chat(&mut self, server: &AppServerSession, row: AgentsOverviewThread, letter: char) {
        if self.mark_target() != Some(row) {
            self.add_agents_overview_error("Selection changed. Mark the chat again.".into());
            return;
        }
        let Some(address) = Address::for_row(row, &self.ssh_backends) else {
            self.add_agents_overview_error("Marks require a local or SSH chat.".into());
            return;
        };
        let path = self.local_settings.codex_home.join("chat-marks.json");
        match toggle(&path, letter, address) {
            Ok(book) => {
                if self.apply_chat_marks(book) {
                    self.refresh_marked_rows(server);
                }
            }
            Err(error) => {
                self.add_agents_overview_error(format!("Could not save chat mark: {error}"));
            }
        }
    }

    fn open_mark_chooser(&mut self, tui: &Tui, server: &AppServerSession, chord: Chord) -> Chooser {
        let mut labels = BTreeMap::new();
        let mut missing = BTreeMap::<BackendId, Vec<_>>::new();
        for (&letter, &target) in &self.chat_marks.slots {
            let label = Arc::new(OnceLock::new());
            labels.insert(letter, (target, Arc::clone(&label)));
            let Some(key) = target else {
                let _ = label.set("Host unavailable".to_string());
                continue;
            };
            let title = (key.backend == server.backend_id()
                && self.current_displayed_thread_id() == Some(key.thread_id))
            .then(|| self.chat_widget.thread_name())
            .flatten()
            .and_then(|name| name.trim().lines().next().map(str::to_owned))
            .or_else(|| {
                self.marked_thread(key)
                    .map(|thread| display_title(thread).to_owned())
            });
            if let Some(title) = title {
                let _ = label.set(title);
            } else {
                missing
                    .entry(key.backend)
                    .or_default()
                    .push((key.thread_id, label));
            }
        }
        // One indexed lookup per missing backend. A closed chooser owns neither
        // a subscription nor a cache, and a late reply cannot relabel a new one.
        let reads = missing
            .into_iter()
            .map(|(backend, slots)| {
                let local = (backend == server.backend_id()).then(|| server.request_handle());
                let remote = local
                    .is_none()
                    .then(|| self.agents_overview_observer(backend))
                    .flatten();
                let frames = tui.frame_requester();
                AbortOnDropHandle::new(tokio::spawn(async move {
                    let ids = slots
                        .iter()
                        .map(|(id, _)| id.to_string())
                        .collect::<Vec<_>>();
                    let mut titles = HashMap::new();
                    let mut remember = |id, thread: codex_app_server_protocol::Thread, _| {
                        titles.insert(id, display_title(&thread).to_owned());
                    };
                    if let Some(handle) = local {
                        let _ = indexed_threads(&handle, &ids, &mut remember).await;
                    } else if let Some(observer) = remote {
                        let _ = observer
                            .read(async |handle| indexed_threads(handle, &ids, &mut remember).await)
                            .await;
                    }
                    for (id, label) in slots {
                        let _ =
                            label.set(titles.remove(&id).unwrap_or_else(|| "Unavailable".into()));
                    }
                    frames.schedule_frame();
                }))
            })
            .collect();
        Chooser {
            chord,
            page: 0,
            labels,
            _reads: reads,
        }
    }

    async fn jump_to_mark(
        &mut self,
        tui: &mut Tui,
        server: &mut AppServerSession,
        letter: char,
        chooser: &Chooser,
    ) -> color_eyre::Result<AppRunControl> {
        let Some(&(target, _)) = chooser.labels.get(&letter) else {
            self.add_agents_overview_error(format!("No chat marked [{letter}]."));
            return Ok(AppRunControl::Continue);
        };
        let Some(row) = target else {
            self.add_agents_overview_error(format!("The host for [{letter}] is unavailable."));
            return Ok(AppRunControl::Continue);
        };
        if row.backend == server.backend_id() && self.startup_history_input.is_none() {
            return Box::pin(self.select_agents_overview_thread(tui, server, row.thread_id)).await;
        }
        // A cross-host handoff is cancellable by dismissing the browser.
        if !self.agents_overview_present() {
            self.open_thread_browser(server, HistoryAction::Resume);
        }
        self.activate_browser_history(tui, server, row, HistoryAction::Resume);
        Ok(AppRunControl::Continue)
    }

    pub(super) async fn route_chat_mark(
        &mut self,
        tui: &mut Tui,
        server: &mut AppServerSession,
        key: KeyEvent,
    ) -> color_eyre::Result<Option<AppRunControl>> {
        let consumed = Some(AppRunControl::Continue);
        if key.kind != KeyEventKind::Press {
            return Ok(self.chat_marks.pending().then_some(AppRunControl::Continue));
        }
        if let Some(mut chooser) = self.chat_marks.pending.take() {
            tui.frame_requester().schedule_frame();
            if !self.marks_enabled()
                || key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::SUPER)
            {
                return Ok(None);
            }
            let step = match key.code {
                KeyCode::Up | KeyCode::PageUp => -1,
                KeyCode::Down | KeyCode::PageDown => 1,
                _ => 0,
            };
            if step != 0 {
                chooser.page = chooser.page.saturating_add(step);
                self.chat_marks.pending = Some(chooser);
                return Ok(consumed);
            }
            if let KeyCode::Char(letter) = key.code
                && letter.is_ascii_alphabetic()
            {
                let letter = letter.to_ascii_lowercase();
                match chooser.chord {
                    Chord::Mark(row) => self.mark_chat(server, row, letter),
                    Chord::Jump => {
                        return self
                            .jump_to_mark(tui, server, letter, &chooser)
                            .await
                            .map(Some);
                    }
                }
            }
            return Ok(consumed);
        }
        if !(JUMP.is_press(key) || MARK.is_press(key))
            || self.key_chord_matcher.is_pending()
            || self.chat_widget.quick_dial_menu_open()
            || !self.marks_enabled()
            || !available(
                &self.keymap,
                self.active_keymap_contexts(),
                KeyBinding::from_event(key),
            )
        {
            return Ok(None);
        }
        let path = self.local_settings.codex_home.join("chat-marks.json");
        match read(&path) {
            Ok(book) => {
                if self.apply_chat_marks(book) {
                    self.refresh_marked_rows(server);
                }
            }
            Err(error) => {
                self.add_agents_overview_error(format!("Could not read chat marks: {error}"));
                return Ok(consumed);
            }
        }
        let chord = if JUMP.is_press(key) {
            Some(Chord::Jump)
        } else if let Some(row) = self.mark_target() {
            Some(Chord::Mark(row))
        } else {
            self.add_agents_overview_error("Select a saved chat to mark.".into());
            None
        };
        self.chat_marks.pending = chord.map(|chord| self.open_mark_chooser(tui, server, chord));
        tui.frame_requester().schedule_frame();
        Ok(consumed)
    }
}
