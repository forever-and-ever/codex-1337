//! The list is the transaction. No keyboard or pointer event can approve a
//! location while it is being entered, or an edit that hasn't been drawn.
mod paint;
mod picker;
mod review;
#[cfg(test)]
mod tests;

use std::cell::Cell;
use std::cell::RefCell;
use std::path::Path;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

use anyhow::Result;
use codex_host_access::Draft;
use codex_host_access::Family;
use codex_host_access::Ticket;
use codex_install_context::host_session;
use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::KeyEventKind;
use crossterm::event::KeyModifiers;
use crossterm::event::MouseButton;
use crossterm::event::MouseEvent;
use crossterm::event::MouseEventKind;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::oneshot;
use tokio_util::task::AbortOnDropHandle;

use super::ChatWidget;
use crate::app_event::AppEvent;
use crate::app_event_sender::AppEventSender;
use crate::bottom_pane::BottomPaneView;
use crate::bottom_pane::CancellationEvent;
use crate::bottom_pane::FileWait;
use crate::bottom_pane::TextArea;
use crate::bottom_pane::ViewPresentation;
use crate::keymap::KeymapContextSet;
use crate::terminal_program_status::ProgramStatusKind;
use crate::tui::FrameRequester;

use paint::Painted;
use picker::Location;
use picker::Picker;
use review::Review;

const VIEW: &str = "host-files";

pub(crate) type FilePointer = Rc<Cell<Option<MouseEvent>>>;

pub(crate) fn listen(tx: &AppEventSender) -> Option<AbortOnDropHandle<()>> {
    host_session::active().then(|| {
        let mut notices = codex_host_access::subscribe();
        let tx = tx.clone();
        AbortOnDropHandle::new(tokio::spawn(async move {
            while !matches!(notices.recv().await, Err(RecvError::Closed)) {
                tx.send(AppEvent::HostAccessRequested);
            }
        }))
    })
}

impl ChatWidget {
    fn file_family(&self) -> Option<Family> {
        codex_host_access::family(&self.thread_id()?.to_string()).ok()
    }

    pub(super) fn access_badge(&self) -> String {
        let family = self.file_family();
        let count = family.and_then(Family::count).unwrap_or_default();
        let unit = if count == 1 { "path" } else { "paths" };
        let waiting = self.has_active_view()
            && self.bottom_pane.active_view_id() != Some(VIEW)
            && self.bottom_pane.file_wait.is_some();
        let hint = if waiting { " /access" } else { "" };
        format!("{}{count} {unit}{hint} ", crate::host_session::badge())
    }

    pub(crate) fn open_access(&mut self) {
        if !host_session::active() {
            return;
        }
        let Some(family) = self.file_family() else {
            self.add_info_message("Send the first message before sharing files.".into(), None);
            return;
        };
        self.show_file_access(family, family.pending_request());
    }

    /// Notices only wake the renderer. Reconcile *after* popping finished
    /// views so a second request cannot get stranded behind the first.
    pub(super) fn tick_file_access(&mut self) {
        if host_session::active() {
            self.sync_file_access(self.file_family());
        }
    }

    fn sync_file_access(&mut self, family: Option<Family>) {
        let Some((family, ticket)) =
            family.and_then(|f| f.pending_request().map(|ticket| (f, ticket)))
        else {
            self.bottom_pane.file_wait = None;
            return;
        };
        self.bottom_pane.file_wait = Some(if ticket.issued_by(family) {
            FileWait::Here
        } else {
            FileWait::Related
        });
        if self.composer_is_empty()
            && self.bottom_pane.no_modal_or_popup_active()
            && family.awaiting_presentation(ticket)
            && self.bottom_pane.file_prompt_ready()
        {
            self.show_file_access(family, Some(ticket));
        }
    }

    fn show_file_access(&mut self, family: Family, ticket: Option<Ticket>) {
        let pointer = FilePointer::default();
        self.bottom_pane.file_pointer = Rc::downgrade(&pointer);
        self.bottom_pane.show_view(Box::new(Editor::new(
            family,
            ticket,
            pointer,
            self.frame_requester.clone(),
        )));
    }

    pub(crate) fn handle_file_mouse(&mut self, mouse: MouseEvent) -> bool {
        let pane = &mut self.bottom_pane;
        if pane.active_view_id() != Some(VIEW) || pane.centered_dialog().is_none() {
            return false;
        }
        if let Some(pointer) = pane.file_pointer.upgrade()
            && matches!(
                mouse.kind,
                MouseEventKind::Down(MouseButton::Left)
                    | MouseEventKind::ScrollUp
                    | MouseEventKind::ScrollDown
            )
        {
            pointer.set(Some(mouse));
            pane.pre_draw_tick();
        }
        true
    }
}

enum Page {
    List,
    Note,
    Path(Location),
    Browse(Location, Box<Picker>),
    Details { lines: Vec<String>, offset: usize },
    Review(Review),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Approve,
    Deny,
    Note,
    Choose(usize),
    Toggle(usize),
    Admin(usize),
    List(usize),
    Create(usize),
    Review,
    Mode(usize),
    Next,
    Install,
    Remove(usize),
    Undo,
    Add,
    Details,
    Stop,
    Back,
    Accept,
    Browse,
    Pick(usize),
    Navigate(usize, bool),
}

enum Update {
    Open(Draft, Option<Review>),
    Review(Review),
    Selected(Draft, usize),
    Browse(Box<Picker>),
    Expanded(picker::Branch),
    Details(Vec<String>),
    Committed,
}

struct Work {
    result: oneshot::Receiver<Result<Update>>,
    kind: WorkKind,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WorkKind {
    Inspect,
    Commit,
}

struct Editor {
    family: Family,
    ticket: Option<Ticket>,
    pointer: FilePointer,
    frame: FrameRequester,
    draft: Option<Draft>,
    pending: Option<Work>,
    page: Page,
    selected: usize,
    note: TextArea,
    error: Option<String>,
    done: bool,
    painted: RefCell<Painted>,
}

impl Editor {
    fn new(
        family: Family,
        ticket: Option<Ticket>,
        pointer: FilePointer,
        frame: FrameRequester,
    ) -> Self {
        let mut view = Self {
            family,
            ticket,
            pointer,
            frame,
            draft: None,
            pending: None,
            page: Page::List,
            selected: 0,
            note: TextArea::new_single_line(),
            error: None,
            done: false,
            painted: RefCell::default(),
        };
        view.run(WorkKind::Inspect, move || {
            let draft = family.review()?;
            let review = draft.installing().then(|| Review::new(&draft));
            Ok(Update::Open(draft, review))
        });
        view
    }

    fn run(&mut self, kind: WorkKind, task: impl FnOnce() -> Result<Update> + Send + 'static) {
        let (tx, rx) = oneshot::channel();
        self.pending = Some(Work { result: rx, kind });
        let frame = self.frame.clone();
        tokio::task::spawn_blocking(move || {
            let _ = tx.send(task());
            frame.schedule_frame();
        });
    }

    fn finish(&mut self, result: Result<Update>) {
        self.pending = None;
        self.painted.take();
        match result {
            Ok(Update::Open(draft, review)) if self.ticket == draft.ticket() => {
                self.draft = Some(draft);
                if let Some(review) = review {
                    self.page = Page::Review(review);
                }
            }
            Ok(Update::Review(review)) => self.page = Page::Review(review),
            Ok(Update::Open(..) | Update::Committed) => self.done = true,
            Ok(Update::Selected(draft, index)) => {
                self.selected = index;
                self.draft = Some(draft);
                self.page = Page::List;
            }
            Ok(Update::Expanded(branch)) => {
                if let Page::Browse(_, picker) = &mut self.page {
                    picker.expand(branch);
                }
            }
            Ok(Update::Browse(picker)) => match std::mem::replace(&mut self.page, Page::List) {
                Page::Path(entry) | Page::Browse(entry, _) => {
                    self.page = Page::Browse(entry, picker);
                }
                other => self.page = other,
            },
            Ok(Update::Details(lines)) => self.page = Page::Details { lines, offset: 0 },
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    fn move_by(&mut self, delta: isize) {
        let Some(draft) = &self.draft else { return };
        let (index, last) = match &mut self.page {
            Page::List => (&mut self.selected, draft.rows().len().saturating_sub(1)),
            Page::Browse(_, picker) => (&mut picker.index, picker.visible.len().saturating_sub(1)),
            Page::Details { offset, .. } | Page::Review(Review { offset, .. }) => {
                (offset, self.painted.borrow().max_scroll)
            }
            _ => return,
        };
        *index = index.saturating_add_signed(delta).min(last);
        self.painted.borrow_mut().targets.clear();
        self.error = None;
    }

    fn defer(&mut self) {
        if let Some(ticket) = self.ticket {
            self.family.defer(ticket);
        }
        self.done = true;
    }

    fn back(&mut self) {
        self.page = match std::mem::replace(&mut self.page, Page::List) {
            Page::Review(_) if self.ticket.is_none() => Page::List,
            Page::List | Page::Review(_) => {
                self.defer();
                Page::List
            }
            Page::Browse(location, _) => Page::Path(location),
            _ => Page::List,
        };
    }

    fn act(&mut self, action: Action) {
        if self.pending.is_some() || self.done {
            return;
        }
        self.error = None;
        let painted = self.painted.take();
        let Some(draft) = &mut self.draft else {
            self.done = true;
            return;
        };
        match action {
            Action::Back => self.back(),
            Action::Review if painted.offers(action) => {
                if draft.edited() {
                    self.error = Some("Apply the access changes first.".into());
                    return;
                }
                let draft = draft.clone();
                self.run(WorkKind::Inspect, move || {
                    Ok(Update::Review(Review::new(&draft)))
                });
            }
            Action::Next => {
                if let Page::Review(review) = &mut self.page {
                    review.next();
                }
            }
            Action::Mode(index) if painted.offers(action) => {
                if let Page::Review(review) = &mut self.page
                    && let Some(mode) = &mut review.files[index].mode
                {
                    mode.toggle();
                }
            }
            Action::Install if painted.offers(action) => {
                let Page::Review(review) = &self.page else {
                    return;
                };
                let mut draft = draft.clone();
                review.prepare(&mut draft);
                self.run(WorkKind::Commit, move || {
                    draft.install()?;
                    Ok(Update::Committed)
                });
            }
            Action::Approve if painted.offers(action) => {
                if !draft.requesting()
                    && let Some(index) = draft.first_issue()
                {
                    self.selected = index;
                    self.error = draft.issue(index);
                    return;
                }
                let draft = draft.clone();
                let note = self.note.text().to_owned();
                self.run(WorkKind::Commit, move || {
                    draft.apply(&note)?;
                    Ok(Update::Committed)
                });
            }
            Action::Deny if painted.offers(action) => match draft.decline(self.note.text()) {
                Ok(()) => self.done = true,
                Err(e) => self.error = Some(e.to_string()),
            },
            Action::Note if draft.requesting() => self.page = Page::Note,
            Action::Choose(i) => {
                if let Some(row) = draft.rows().get(i) {
                    self.selected = i;
                    self.page = Page::Path(Location::edit(i, row));
                }
            }
            Action::Toggle(i) => {
                self.selected = i;
                draft.toggle(i);
            }
            Action::Admin(i) => {
                self.selected = i;
                draft.toggle_admin(i);
            }
            Action::List(i) => draft.list_only(i),
            Action::Create(i) => draft.create(i),
            Action::Remove(i) => {
                draft.remove(i);
                self.selected = i.min(draft.rows().len().saturating_sub(1));
            }
            Action::Undo => {
                if let Some(i) = draft.undo() {
                    self.selected = i;
                }
            }
            Action::Add if !draft.requesting() => {
                self.page = Page::Path(Location::new(draft.rows().len()));
            }
            Action::Accept => match &self.page {
                Page::Path(location) => self.select_path(location.path()),
                Page::Note => self.page = Page::List,
                _ => {}
            },
            Action::Browse => {
                if let Page::Path(location) = &self.page {
                    let hint = location.path();
                    let root = host_session::picker_root()
                        .unwrap_or(Path::new("/"))
                        .to_owned();
                    self.run(WorkKind::Inspect, move || {
                        Ok(Update::Browse(Box::new(Picker::start(&hint, root)?)))
                    });
                }
            }
            Action::Navigate(index, right) => {
                if let Page::Browse(_, picker) = &mut self.page
                    && let Some((dir, depth)) = picker.navigate(index, right)
                {
                    if depth == 0 {
                        self.browse(dir);
                    } else {
                        self.run(WorkKind::Inspect, move || {
                            Ok(Update::Expanded(picker::Branch::read(dir, depth)?))
                        });
                    }
                }
            }
            Action::Pick(index) => {
                if let Page::Browse(_, picker) = &self.page
                    && let Some(item) = picker.item(index)
                {
                    let path = item.path.clone();
                    if item.kind == picker::Kind::Parent {
                        self.browse(path);
                    } else {
                        self.select_path(path);
                    }
                }
            }
            Action::Details => {
                let draft = draft.clone();
                let index = self.selected;
                let note = self.note.text().to_owned();
                self.run(WorkKind::Inspect, move || {
                    Ok(Update::Details(picker::details(&draft, index, &note)))
                });
            }
            Action::Stop => self.family.stop(),
            _ => {}
        }
    }

    fn browse(&mut self, dir: PathBuf) {
        self.run(WorkKind::Inspect, move || {
            Ok(Update::Browse(Box::new(Picker::read(dir)?)))
        });
    }

    fn select_path(&mut self, path: PathBuf) {
        let (Some(draft), Page::Path(location) | Page::Browse(location, _)) =
            (&self.draft, &self.page)
        else {
            return;
        };
        let index = location.index;
        let mut draft = draft.clone();
        self.run(WorkKind::Inspect, move || {
            draft.select(index, &path)?;
            Ok(Update::Selected(draft, index))
        });
    }

    fn mouse(&mut self, event: MouseEvent) {
        if self.pending.is_some() || !event.modifiers.is_empty() {
            return;
        }
        match event.kind {
            MouseEventKind::ScrollDown => self.move_by(1),
            MouseEventKind::ScrollUp => self.move_by(-1),
            MouseEventKind::Down(MouseButton::Left) => {
                let target = self
                    .painted
                    .borrow()
                    .targets
                    .iter()
                    .find_map(|(rect, action)| {
                        rect.contains((event.column, event.row).into())
                            .then_some(*action)
                    });
                if let Some(action) = target {
                    self.act(action);
                }
            }
            _ => return,
        }
        self.frame.schedule_interactive_frame();
    }

    fn input(&mut self) -> Option<&mut TextArea> {
        match &mut self.page {
            Page::Note => Some(&mut self.note),
            Page::Path(location) => Some(&mut location.input),
            _ => None,
        }
    }
}

impl BottomPaneView for Editor {
    fn view_id(&self) -> Option<&'static str> {
        Some(VIEW)
    }

    fn presentation(&self) -> ViewPresentation {
        ViewPresentation::Centered
    }

    fn terminal_title_requires_action(&self) -> bool {
        // Open the input gate only after painting the actual choices,
        // not the placeholder while source inspection is in flight.
        self.draft.is_some()
    }

    fn program_status_blocked_kind(&self) -> Option<ProgramStatusKind> {
        self.draft
            .as_ref()
            .is_some_and(Draft::requesting)
            .then_some(ProgramStatusKind::Permission)
    }

    fn keymap_contexts(&self) -> KeymapContextSet {
        KeymapContextSet::raw_key_capture()
    }

    fn handle_key_event(&mut self, key: KeyEvent) {
        use KeyCode::Backspace;
        use KeyCode::Char;
        use KeyCode::Delete;
        use KeyCode::Down;
        use KeyCode::End;
        use KeyCode::Enter;
        use KeyCode::Esc;
        use KeyCode::Home;
        use KeyCode::Left;
        use KeyCode::PageDown;
        use KeyCode::PageUp;
        use KeyCode::Tab;
        use KeyCode::Up;
        if self.done || key.kind == KeyEventKind::Release {
            return;
        }
        if self.pending.is_some() {
            if key.code == Esc && key.kind == KeyEventKind::Press {
                self.on_ctrl_c();
            }
            return;
        }
        if key.code == Esc && key.kind == KeyEventKind::Press {
            self.act(Action::Back);
            return;
        }
        if self.draft.is_none() {
            return;
        }
        if key.kind == KeyEventKind::Press && key.modifiers.is_empty() {
            match (&self.page, key.code) {
                (Page::Path(_), Tab) => return self.act(Action::Browse),
                (Page::Note | Page::Path(_), Enter) | (Page::Note, Tab) => {
                    return self.act(Action::Accept);
                }
                _ => {}
            }
        }
        if let Some(input) = self.input() {
            input.input(key);
            self.error = None;
            return;
        }
        if !key.modifiers.difference(KeyModifiers::SHIFT).is_empty() {
            return;
        }
        if let Page::Browse(_, picker) = &mut self.page
            && (matches!(key.code, Char(_))
                || key.code == Backspace && !picker.filter.text().is_empty())
        {
            picker.filter.input(key);
            picker.filter_changed();
            self.painted.borrow_mut().targets.clear();
            self.error = None;
            return;
        }
        let page = isize::from(self.painted.borrow().page.max(1));
        match key.code {
            Up => return self.move_by(-1),
            Down => return self.move_by(1),
            PageDown => return self.move_by(page),
            PageUp => return self.move_by(-page),
            Home => return self.move_by(isize::MIN),
            End => return self.move_by(isize::MAX),
            _ if key.kind != KeyEventKind::Press => return,
            _ => {}
        }
        let code = match key.code {
            Char(c) => Char(c.to_ascii_lowercase()),
            other => other,
        };
        let i = self.selected;
        let action = match (&self.page, code) {
            (Page::Review(_), Char('a')) => Action::Install,
            (Page::Review(_) | Page::List, Char('d')) => Action::Deny,
            (Page::Review(_), Tab) => Action::Next,
            (Page::Review(_), Char('m')) => {
                let target = self
                    .painted
                    .borrow()
                    .targets
                    .iter()
                    .find_map(|(_, a)| matches!(a, Action::Mode(_)).then_some(*a));
                let Some(action) = target else { return };
                action
            }
            (Page::List, Char('r')) => Action::Admin(i),
            (Page::List, Char('l')) => Action::List(i),
            (Page::List, Char('n')) => Action::Create(i),
            (Page::List, Char('i')) => Action::Review,
            (Page::List, Char('a')) => Action::Approve,
            (Page::List, Char('f')) => Action::Note,
            (Page::List, Enter) => Action::Choose(i),
            (Page::List, Char(' ')) => Action::Toggle(i),
            (Page::List, Delete) => Action::Remove(i),
            (Page::List, Char('u')) => Action::Undo,
            (Page::List, Char('+')) => Action::Add,
            (Page::List, Char('?')) => Action::Details,
            (Page::Details { .. }, Char('s')) => Action::Stop,
            (Page::Details { .. }, Char('?') | Enter) | (Page::Browse(_, _), Tab) => Action::Back,
            (Page::Browse(_, picker), Enter) => Action::Pick(picker.index),
            (Page::Browse(_, picker), Backspace | Left) => Action::Navigate(picker.index, false),
            (Page::Browse(_, picker), KeyCode::Right) => Action::Navigate(picker.index, true),
            _ => return,
        };
        self.act(action);
    }

    fn handle_paste(&mut self, pasted: String) -> bool {
        if self.pending.is_some() {
            return false;
        }
        match &mut self.page {
            Page::Path(location) => {
                let path = pasted.trim_end_matches(['\r', '\n']);
                if path.contains(char::is_control) {
                    self.error = Some("Paste one path at a time.".into());
                    return true;
                }
                location.replace(path);
            }
            Page::List
                if self
                    .draft
                    .as_ref()
                    .and_then(|d| d.rows().get(self.selected))
                    .is_some() =>
            {
                self.act(Action::Choose(self.selected));
                return self.handle_paste(pasted);
            }
            _ => {
                let Some(input) = self.input() else {
                    return false;
                };
                input.insert_str_at(input.cursor(), &pasted);
            }
        }
        self.error = None;
        true
    }

    fn pre_draw_tick(&mut self, _now: Instant) -> bool {
        if let Some(event) = self.pointer.take() {
            self.mouse(event);
        }
        if let Some(job) = &mut self.pending {
            match job.result.try_recv() {
                Ok(result) => self.finish(result),
                Err(oneshot::error::TryRecvError::Closed) => {
                    self.finish(Err(anyhow::anyhow!("File inspection stopped.")));
                }
                Err(oneshot::error::TryRecvError::Empty) => return false,
            }
            return true;
        }
        if self.ticket.is_some() && self.ticket != self.family.pending_request() {
            self.done = true;
        }
        false
    }

    fn prefer_esc_to_handle_key_event(&self) -> bool {
        true
    }

    fn on_ctrl_c(&mut self) -> CancellationEvent {
        if self
            .pending
            .as_ref()
            .is_none_or(|work| work.kind == WorkKind::Inspect)
        {
            self.defer();
        }
        CancellationEvent::Handled
    }

    fn is_complete(&self) -> bool {
        self.done
    }
}
