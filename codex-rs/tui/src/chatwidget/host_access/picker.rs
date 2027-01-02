use std::path::Path;
use std::path::PathBuf;

use anyhow::Context;
use anyhow::Result;
use codex_host_access::Draft;
use codex_host_access::Row;

use crate::bottom_pane::TextArea;

pub(super) struct Location {
    pub index: usize,
    pub input: TextArea,
}

impl Location {
    pub fn new(index: usize) -> Self {
        Self {
            index,
            input: TextArea::new_single_line(),
        }
    }

    pub fn edit(index: usize, row: &Row) -> Self {
        let mut location = Self::new(index);
        if let Some(path) = row.path().to_str() {
            location.replace(path);
        }
        location
    }

    pub fn replace(&mut self, text: &str) {
        self.input.set_text_clearing_elements(text);
        self.input.set_cursor(self.input.text().len());
    }

    pub fn path(&self) -> PathBuf {
        codex_host_access::desktop_path(self.input.text())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    File,
    Folder,
    Open,
    Parent,
}

pub(super) struct Item {
    pub label: String,
    pub path: PathBuf,
    pub depth: usize,
    pub kind: Kind,
}

impl Item {
    pub fn marker(&self) -> &'static str {
        match self.kind {
            Kind::Folder => "▷ ",
            Kind::Open => "▽ ",
            Kind::File | Kind::Parent => "  ",
        }
    }
}

/// Preorder of the expanded branches. A collapse discards the entire
/// descendant slice, so reopening a folder always refreshes it.
pub(super) struct Picker {
    pub dir: PathBuf,
    items: Vec<Item>,
    pub visible: Vec<usize>,
    pub filter: TextArea,
    pub index: usize,
}

pub(super) struct Branch {
    path: PathBuf,
    children: Vec<Item>,
}

impl Branch {
    pub(super) fn read(path: PathBuf, depth: usize) -> Result<Self> {
        if !path.canonicalize().is_ok_and(|real| real == path) {
            anyhow::bail!("Choose the real folder path.");
        }
        let mut entries = Vec::new();
        for entry in path
            .read_dir()
            .context("Cannot open folder. Enter a path instead.")?
        {
            let Ok(entry) = entry else { continue };
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if (kind.is_dir() || kind.is_file()) && !name.chars().any(char::is_control) {
                entries.push((kind.is_file(), name));
            }
        }
        entries.sort_unstable();
        let children = entries
            .into_iter()
            .map(|(file, name)| Item {
                path: path.join(&name),
                kind: if file { Kind::File } else { Kind::Folder },
                label: if file { name } else { format!("{name}/") },
                depth,
            })
            .collect();
        Ok(Self { path, children })
    }
}

impl Picker {
    pub fn items_len(&self) -> usize {
        self.items.len()
    }

    pub fn item(&self, index: usize) -> Option<&Item> {
        self.items.get(*self.visible.get(index)?)
    }

    pub fn filter_changed(&mut self) {
        let query = self.filter.text().to_lowercase();
        self.visible.clear();
        self.visible
            .extend(self.items.iter().enumerate().filter_map(|(i, item)| {
                (query.is_empty() || (item.depth > 0 && item.label.to_lowercase().contains(&query)))
                    .then_some(i)
            }));
        self.index = 0;
    }

    fn focus(&mut self, raw: usize) {
        self.filter.set_text_clearing_elements("");
        self.visible = (0..self.items.len()).collect();
        self.index = raw;
    }

    pub fn expand(&mut self, branch: Branch) {
        if let Some(i) = self
            .items
            .iter()
            .position(|item| item.path == branch.path && item.kind == Kind::Folder)
        {
            self.items[i].kind = Kind::Open;
            let start = i + 1;
            self.items.splice(start..start, branch.children);
            self.focus(i);
        }
    }

    /// Left folds or selects the parent; right unfolds or visits the first child.
    /// The root's parent is a new tree, not a selection.
    pub fn navigate(&mut self, index: usize, right: bool) -> Option<(PathBuf, usize)> {
        let i = *self.visible.get(index)?;
        let item = &self.items[i];
        let depth = item.depth;
        match (item.kind, right) {
            (Kind::Parent, _) | (Kind::Open, false) if depth == 0 => {
                return Some((self.dir.parent()?.to_owned(), 0));
            }
            (Kind::Folder, true) => return Some((item.path.clone(), depth + 1)),
            (Kind::Open, false) => {
                let count = self.items[i + 1..]
                    .iter()
                    .take_while(|child| child.depth > depth)
                    .count();
                self.items.drain(i + 1..i + 1 + count);
                self.items[i].kind = Kind::Folder;
                self.focus(i);
            }
            (Kind::Open, true)
                if self
                    .items
                    .get(i + 1)
                    .is_some_and(|child| child.depth > depth) =>
            {
                self.focus(i + 1);
            }
            (_, false) => {
                let parent = self.items[..i]
                    .iter()
                    .rposition(|row| row.kind == Kind::Open && row.depth < depth)?;
                self.focus(parent);
            }
            _ => {}
        }
        None
    }

    pub fn start(hint: &Path, root: PathBuf) -> Result<Self> {
        // The picker may start beside a file, but never selects that folder.
        let dir = if hint.is_absolute() && hint.canonicalize().is_ok_and(|real| real == hint) {
            if hint.is_dir() {
                hint.to_owned()
            } else {
                hint.parent().map_or(root, Path::to_owned)
            }
        } else {
            root
        };
        Self::read(dir)
    }

    pub fn read(dir: PathBuf) -> Result<Self> {
        let mut items = vec![Item {
            label: "Choose this folder".into(),
            path: dir.clone(),
            depth: 0,
            kind: Kind::Open,
        }];
        items.extend(Branch::read(dir.clone(), 1)?.children);
        if let Some(parent) = dir.parent() {
            items.push(Item {
                label: "../".into(),
                path: parent.to_owned(),
                depth: 0,
                kind: Kind::Parent,
            });
        }
        Ok(Self {
            dir,
            visible: (0..items.len()).collect(),
            filter: TextArea::new_single_line(),
            items,
            index: 0,
        })
    }
}

pub(super) fn details(draft: &Draft, index: usize, note: &str) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(row) = draft.rows().get(index) {
        lines.push(format!("{}  {}", row.path().display(), row.label()));
        if let Some(suggestion) = row.suggestion() {
            lines.push(suggestion.reason.clone());
            if row.path() != codex_host_access::desktop_path(&suggestion.path) {
                lines.push(format!("Requested: {}", suggestion.path));
            }
        }
        if let Some(old) = draft.previous(row) {
            lines.push(format!("Currently {old}"));
        }
        if let Some(notice) = draft.notice(index) {
            lines.push(notice);
        }
        if row.resolved() && (draft.requesting() || draft.notice(index).is_none()) {
            match draft.exclusions(row) {
                Ok(cuts) => lines.extend(
                    cuts.iter()
                        .map(|cut| format!("Excluded: {}", row.path().join(cut).display())),
                ),
                Err(e) => lines.push(e.to_string()),
            }
        }
        lines.push(String::new());
    }
    if !note.trim().is_empty() {
        lines.push(format!("Note for agent: {note}"));
        lines.push(String::new());
    }
    lines.extend([
        "Forks, side chats and workers share access until revoked. Rewind keeps it.".into(),
        "Files follow their names on the same mount. Replaced folders need approval.".into(),
        "Folders include future files, not nested mounts or the active Host profile.".into(),
        "The agent sees approved desktop paths under /files.".into(),
        "[ls] shares names and types only. Root files are working copies.".into(),
        "Listings and copies last until this window closes. Review edits before installing.".into(),
        "Revocation affects new commands, not running ones or copies.".into(),
    ]);
    if draft.requesting() {
        lines.push("Removing a request leaves existing access intact.".into());
    }
    lines
}
