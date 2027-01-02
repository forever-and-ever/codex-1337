//! A tree of direct listings. Only the caller knows which filesystem it belongs to.
//! A read never selects a path; a choice never opens a directory.

mod paint;

use super::ChatWidget;
use crate::bottom_pane::TextArea;
use crate::key_hint;
use crate::key_hint::is_plain_text_key_event;
use crate::keymap::KeymapContext;
use crate::keymap::KeymapContextSet;
use crate::keymap::ListAction;
use crate::keymap::RuntimeKeymap;
use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::KeyEventKind;
use crossterm::event::MouseButton;
use crossterm::event::MouseEvent;
use crossterm::event::MouseEventKind;
use std::cell::Cell;
use std::cell::RefCell;
use std::path::Path;
use std::path::PathBuf;
use std::rc::Rc;

use paint::Painted;
pub(crate) use paint::Status;

#[derive(Default)]
pub(crate) struct Pointer {
    view: &'static str,
    event: Cell<Option<MouseEvent>>,
}

pub(crate) type FilePointer = Rc<Pointer>;

impl Pointer {
    pub(crate) fn take(&self) -> Option<MouseEvent> {
        self.event.take()
    }
}

impl ChatWidget {
    pub(crate) fn file_pointer(&mut self, view: &'static str) -> FilePointer {
        let pointer = Rc::new(Pointer {
            view,
            event: Cell::default(),
        });
        self.bottom_pane.file_pointer = Rc::downgrade(&pointer);
        pointer
    }

    pub(crate) fn handle_file_mouse(&mut self, mouse: MouseEvent) -> bool {
        let pane = &mut self.bottom_pane;
        let Some(pointer) = pane.file_pointer.upgrade() else {
            return false;
        };
        if pane.active_view_id() != Some(pointer.view) || pane.centered_dialog().is_none() {
            return false;
        }
        if matches!(
            mouse.kind,
            MouseEventKind::Down(MouseButton::Left)
                | MouseEventKind::ScrollUp
                | MouseEventKind::ScrollDown
        ) {
            pointer.event.set(Some(mouse));
            pane.pre_draw_tick();
            self.frame_requester.schedule_interactive_frame();
        }
        true
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Entry {
    Folder,
    File,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Folded,
    Open,
    File,
}

struct Row {
    path: PathBuf,
    label: String,
    search: String,
    kind: Kind,
    depth: usize,
}

impl Row {
    fn root(path: PathBuf) -> Self {
        Self {
            path,
            label: "Choose this folder".into(),
            search: String::new(),
            kind: Kind::Open,
            depth: 0,
        }
    }
}

#[derive(Debug)]
pub(crate) struct Read {
    path: PathBuf,
    // None replaces the root. The caller freezes the tree until the reply or cancellation.
    parent: Option<usize>,
}

pub(crate) struct Branch {
    read: Read,
    children: Vec<Row>,
}

impl Read {
    pub(crate) fn root(path: PathBuf) -> Self {
        Self { path, parent: None }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn listing(self, entries: impl IntoIterator<Item = (Entry, String)>) -> Branch {
        // Even a remote listing can only append one literal name to the requested path.
        let mut names = entries
            .into_iter()
            .filter_map(|(kind, name)| {
                let path = Path::new(&name);
                (path.file_name() == Some(path.as_os_str())
                    && crate::controller::visible(&name) == name)
                    .then(|| (kind, name.starts_with('.'), name.to_lowercase(), name))
            })
            .collect::<Vec<_>>();
        names.sort_unstable();
        names.dedup();
        let children = names
            .into_iter()
            .map(|(entry, _, search, name)| {
                let path = self.path.join(&name);
                let (kind, label) = match entry {
                    Entry::Folder => (Kind::Folded, format!("{name}/")),
                    Entry::File => (Kind::File, name),
                };
                Row {
                    path,
                    label,
                    search,
                    kind,
                    depth: 0,
                }
            })
            .collect();
        Branch {
            read: self,
            children,
        }
    }
}

#[derive(Debug)]
pub(crate) enum Action {
    Browse(Read),
    Choose(PathBuf),
    Back,
}

#[derive(Clone, Copy)]
enum Command {
    Move(isize),
    Left,
    Right,
    Parent,
    Root,
    Choose,
    Hidden,
    Back,
}

pub(crate) struct Browser {
    // Preorder: descendants occupy one contiguous slice. Folding evicts it,
    // so reopening a folder refreshes its contents.
    rows: Vec<Row>,
    visible: Vec<usize>,
    index: usize,
    hide_dotfiles: bool,
    query: TextArea,
    keys: RuntimeKeymap,
    painted: RefCell<Painted>,
}

impl Browser {
    pub(crate) fn new(root: PathBuf, keys: RuntimeKeymap, vim: bool) -> Self {
        let mut query = TextArea::new_single_line();
        query.set_keymap_bindings(&keys);
        if vim {
            query.set_vim_enabled(true);
            query.enter_vim_insert_mode();
        }
        Self {
            rows: vec![Row::root(root)],
            visible: vec![0],
            index: 0,
            hide_dotfiles: false,
            query,
            keys,
            painted: RefCell::default(),
        }
    }

    pub(crate) fn from_listing(branch: Branch) -> Self {
        let mut tree = Self::new(branch.read.path.clone(), RuntimeKeymap::defaults(), false);
        tree.attach(branch);
        tree
    }

    pub(crate) fn attach(&mut self, branch: Branch) {
        let Branch { read, mut children } = branch;
        let (index, focus) = if let Some(parent) = read.parent {
            let row = &mut self.rows[parent];
            debug_assert_eq!(row.path, read.path);
            row.kind = Kind::Open;
            (parent, parent)
        } else {
            // After ascending, keep the folder we came from in view.
            let focus = children
                .iter()
                .position(|child| child.path == self.rows[0].path)
                .map_or(0, |i| i + 1);
            self.rows.clear();
            self.rows.push(Row::root(read.path));
            (0, focus)
        };
        let depth = self.rows[index].depth + 1;
        for child in &mut children {
            child.depth = depth;
        }
        let start = index + 1;
        self.rows.splice(start..start, children);
        self.focus(focus);
    }

    fn absolute(&self) -> Option<&Path> {
        let path = Path::new(self.query.text());
        path.is_absolute().then_some(path)
    }

    fn current(&self) -> Option<usize> {
        self.visible.get(self.index).copied()
    }

    fn first_child(&self, index: usize) -> Option<usize> {
        let depth = self.rows[index].depth;
        self.rows[index + 1..]
            .iter()
            .take_while(|child| child.depth > depth)
            .position(|child| {
                child.depth == depth + 1 && !(self.hide_dotfiles && child.label.starts_with('.'))
            })
            .map(|n| index + n + 1)
    }

    fn filter(&mut self) {
        let query = self.query.text().to_lowercase();
        self.index = 0;
        self.visible.clear();
        self.painted.get_mut().targets.clear();
        if self.absolute().is_some() {
            return;
        }
        let mut hidden = None;
        for (i, row) in self.rows.iter().enumerate() {
            if hidden.is_some_and(|depth| row.depth > depth) {
                continue;
            }
            hidden = (self.hide_dotfiles && row.label.starts_with('.')).then_some(row.depth);
            if hidden.is_none() && row.search.contains(&query) {
                self.visible.push(i);
            }
        }
    }

    fn focus(&mut self, raw: usize) {
        self.query.set_text_clearing_elements("");
        if self.query.is_vim_enabled() {
            self.query.enter_vim_insert_mode();
        }
        self.filter();
        self.index = self.visible.binary_search(&raw).unwrap_or(0);
    }

    fn parent(&self) -> Option<Action> {
        Some(Action::Browse(Read::root(
            self.rows[0].path.parent()?.to_owned(),
        )))
    }

    fn act(&mut self, command: Command) -> Option<Action> {
        self.painted.get_mut().targets.clear();
        match command {
            Command::Move(delta) => {
                self.index = self
                    .index
                    .saturating_add_signed(delta)
                    .min(self.visible.len().saturating_sub(1));
            }
            Command::Back => {
                if self.query.text().is_empty() {
                    return Some(Action::Back);
                }
                self.focus(self.current().unwrap_or(0));
            }
            Command::Hidden => {
                let old = self.current();
                self.hide_dotfiles = !self.hide_dotfiles;
                self.filter();
                if let Some(index) = old.and_then(|i| self.visible.binary_search(&i).ok()) {
                    self.index = index;
                }
            }
            Command::Parent => return self.parent(),
            Command::Choose | Command::Root => {
                let path = if let Some(path) = self.absolute() {
                    path.to_owned()
                } else {
                    let row = &self.rows[self.current()?];
                    if matches!(command, Command::Root) && row.kind == Kind::File {
                        return None;
                    }
                    row.path.clone()
                };
                return Some(match command {
                    Command::Choose => Action::Choose(path),
                    _ => Action::Browse(Read::root(path)),
                });
            }
            Command::Left | Command::Right => {
                let i = self.current()?;
                let row = &self.rows[i];
                let depth = row.depth;
                match (command, row.kind) {
                    (Command::Right, Kind::Folded) => {
                        return Some(Action::Browse(Read {
                            path: row.path.clone(),
                            parent: Some(i),
                        }));
                    }
                    (Command::Right, Kind::Open) => {
                        if let Some(child) = self.first_child(i) {
                            self.focus(child);
                        }
                    }
                    (Command::Left, _) if depth == 0 => return self.parent(),
                    (Command::Left, Kind::Open) => {
                        let n = self.rows[i + 1..]
                            .iter()
                            .take_while(|child| child.depth > depth)
                            .count();
                        self.rows.drain(i + 1..i + 1 + n);
                        self.rows[i].kind = Kind::Folded;
                        self.focus(i);
                    }
                    (Command::Left, _) => {
                        let parent = self.rows[..i].iter().rposition(|row| row.depth < depth)?;
                        self.focus(parent);
                    }
                    _ => {}
                }
            }
        }
        None
    }

    pub(crate) fn contexts(&self) -> KeymapContextSet {
        let contexts = KeymapContextSet::new(self.query.keymap_context());
        if self.query.is_vim_operator_pending() {
            contexts
        } else {
            contexts.with(KeymapContext::List)
        }
    }

    pub(crate) fn key(&mut self, key: KeyEvent) -> Option<Action> {
        use ListAction as List;
        if key.kind == KeyEventKind::Release {
            return None;
        }
        let navigation = self.keys.list.action_for(key);
        let path = self.absolute().is_some();
        let command = if is_plain_text_key_event(key)
            || self.query.is_vim_operator_pending()
            || self.query.should_handle_vim_insert_escape(key) && !self.query.text().is_empty()
        {
            None
        } else {
            let page = isize::from(self.painted.borrow().page.max(1));
            match navigation {
                Some(List::MoveUp) => Some(Command::Move(-1)),
                Some(List::MoveDown) => Some(Command::Move(1)),
                Some(List::PageUp) => Some(Command::Move(-page)),
                Some(List::PageDown) => Some(Command::Move(page)),
                Some(List::JumpTop) if !path => Some(Command::Move(isize::MIN)),
                Some(List::JumpBottom) if !path => Some(Command::Move(isize::MAX)),
                Some(List::MoveLeft) if !path => Some(Command::Left),
                Some(List::MoveRight) if !path => Some(Command::Right),
                Some(List::Cancel) => Some(Command::Back),
                Some(List::Accept) => Some(Command::Choose),
                None if key_hint::plain(KeyCode::Tab).is_press(key) => Some(Command::Root),
                None if key_hint::plain(KeyCode::Backspace).is_press(key)
                    && self.query.text().is_empty() =>
                {
                    Some(Command::Parent)
                }
                None if key_hint::alt(KeyCode::Char('.')).is_press(key) => Some(Command::Hidden),
                _ => None,
            }
        };
        if let Some(command) = command {
            if key.kind != KeyEventKind::Press && !matches!(command, Command::Move(_)) {
                return None;
            }
            return self.act(command);
        }
        let old = self.query.text_revision();
        self.query.input(key);
        if self.query.text_revision() != old {
            self.filter();
        }
        None
    }

    pub(crate) fn paste(&mut self, text: &str) -> Result<(), &'static str> {
        let text = text.trim_end_matches(['\r', '\n']);
        if crate::controller::visible(text) != text {
            return Err("Paste one path at a time.");
        }
        if Path::new(text).is_absolute() {
            self.query.set_text_clearing_elements(text);
            self.query.set_cursor(text.len());
        } else {
            self.query.insert_str_at(self.query.cursor(), text);
        }
        self.filter();
        Ok(())
    }

    pub(crate) fn mouse(&mut self, event: MouseEvent) -> Option<Action> {
        if !event.modifiers.is_empty() {
            return None;
        }
        let command =
            match event.kind {
                MouseEventKind::ScrollDown => Command::Move(1),
                MouseEventKind::ScrollUp => Command::Move(-1),
                MouseEventKind::Down(MouseButton::Left) => {
                    let (index, command) = self.painted.borrow().targets.iter().find_map(
                        |(rect, index, command)| {
                            rect.contains((event.column, event.row).into())
                                .then_some((*index, *command))
                        },
                    )?;
                    if let Some(index) = index {
                        self.index = index;
                    }
                    command
                }
                _ => return None,
            };
        self.act(command)
    }
}
