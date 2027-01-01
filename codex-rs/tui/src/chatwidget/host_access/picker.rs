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

pub(super) struct Item {
    pub label: String,
    pub path: PathBuf,
    pub enter: bool,
}

pub(super) struct Picker {
    pub dir: PathBuf,
    items: Vec<Item>,
    pub visible: Vec<usize>,
    pub filter: TextArea,
    pub index: usize,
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
                (query.is_empty()
                    || (item.path.parent() == Some(&self.dir)
                        && item.label.to_lowercase().contains(&query)))
                .then_some(i)
            }));
        self.index = 0;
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
        let mut entries = Vec::new();
        for entry in dir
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
        let mut items = vec![Item {
            label: "Choose this folder".into(),
            path: dir.clone(),
            enter: false,
        }];
        if let Some(parent) = dir.parent() {
            items.push(Item {
                label: "../".into(),
                path: parent.to_owned(),
                enter: true,
            });
        }
        items.extend(entries.into_iter().map(|(file, name)| Item {
            path: dir.join(&name),
            enter: !file,
            label: if file { name } else { format!("{name}/") },
        }));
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
        if row.resolved() {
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
