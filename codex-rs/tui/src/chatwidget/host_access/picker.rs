use std::path::Path;
use std::path::PathBuf;

use anyhow::Context;
use anyhow::Result;
use codex_host_access::Draft;
use codex_host_access::Row;

use crate::bottom_pane::TextArea;
use crate::chatwidget::file_browser::Branch;
use crate::chatwidget::file_browser::Entry;
use crate::chatwidget::file_browser::Read;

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

pub(super) fn start(hint: &Path, root: PathBuf) -> Result<Branch> {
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
    read(Read::root(dir))
}

pub(super) fn read(request: Read) -> Result<Branch> {
    let path = request.path();
    if !path.canonicalize().is_ok_and(|real| real == path) {
        anyhow::bail!("Choose the real folder path.");
    }
    let entries = path
        .read_dir()
        .context("Cannot open folder. Enter a path instead.")?
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let kind = entry.file_type().ok()?;
            let kind = if kind.is_dir() {
                Entry::Folder
            } else if kind.is_file() {
                Entry::File
            } else {
                return None;
            };
            Some((kind, entry.file_name().into_string().ok()?))
        });
    Ok(request.listing(entries))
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
