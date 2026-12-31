use std::collections::BTreeMap;
use std::path::Path;
use std::path::PathBuf;
use std::sync::LazyLock;
use std::sync::MutexGuard;
use std::sync::PoisonError;

use anyhow::Context;
use anyhow::Result;
use anyhow::ensure;
use serde::Deserialize;
use serde::Serialize;
use tokio::sync::broadcast;
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::Binding;
use crate::Desk;
use crate::Family;
use crate::Grant;
use crate::Handle;
use crate::Table;
use crate::launch;
use crate::law;

static NOTICES: LazyLock<broadcast::Sender<()>> = LazyLock::new(|| broadcast::channel(8).0);

pub fn subscribe() -> broadcast::Receiver<()> {
    NOTICES.subscribe()
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Suggestion {
    pub path: String,
    pub reason: String,
    #[serde(default)]
    pub read_only: bool,
}

pub fn desktop_path(text: &str) -> PathBuf {
    let path = Path::new(text);
    if let Ok(suffix) = path.strip_prefix("~")
        && let Some(home) = std::env::home_dir()
    {
        return home.join(suffix);
    }
    path.to_path_buf()
}

pub(super) fn alias_ok(name: &str) -> bool {
    (1..=48).contains(&name.len())
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
}

pub(super) fn plain(s: &str, max: usize) -> bool {
    !s.trim().is_empty()
        && s.len() <= max
        && !s.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

#[derive(Debug, Serialize)]
pub struct Substitution {
    requested: String,
    granted: String,
}

/// This is the entire decision surface visible to the requester.
#[derive(Debug, Serialize)]
#[serde(tag = "decision", rename_all = "lowercase")]
pub enum Decision {
    Approved {
        #[serde(skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        granted: Vec<Handle>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        substituted: Vec<Substitution>,
    },
    Denied {
        #[serde(skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        granted: [Handle; 0],
    },
}

fn message(note: &str) -> Option<String> {
    let note = note.trim();
    (!note.is_empty()).then(|| note.to_owned())
}

pub(super) struct Pending {
    id: Uuid,
    rows: Vec<Suggestion>,
    sender: oneshot::Sender<Decision>,
}

impl Desk {
    fn pending(&self) -> MutexGuard<'_, BTreeMap<Uuid, Pending>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Dropping a canceled call withdraws the prompt, even if an old panel survives it.
pub struct Request {
    family: Family,
    id: Uuid,
    reply: oneshot::Receiver<Decision>,
}

impl Request {
    pub async fn answer(mut self) -> Result<Decision> {
        Ok((&mut self.reply).await?)
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        let mut pending = self.family.desk.pending();
        if pending
            .get(&self.family.id)
            .is_some_and(|p| p.id == self.id)
        {
            pending.remove(&self.family.id);
            let _ = NOTICES.send(());
        }
    }
}

#[derive(Clone)]
pub struct Draft {
    family: Family,
    request: Option<Uuid>,
    initial: Table,
    rows: Vec<Row>,
    removed: Vec<(usize, Row)>,
}

#[derive(Clone)]
enum Source {
    Request(Suggestion),
    Existing(String),
    Selected,
}

#[derive(Clone)]
struct Unavailable {
    path: PathBuf,
    message: String,
}

#[derive(Clone)]
pub struct Row {
    source: Source,
    target: Result<Binding, Unavailable>,
    write: bool,
}

impl Row {
    pub fn suggestion(&self) -> Option<&Suggestion> {
        match &self.source {
            Source::Request(row) => Some(row),
            _ => None,
        }
    }

    pub fn path(&self) -> &Path {
        match &self.target {
            Ok(binding) => &binding.path,
            Err(missing) => &missing.path,
        }
    }

    fn key(&self) -> Result<&str> {
        match &self.source {
            Source::Existing(key) => Ok(key),
            _ => self.path().to_str().context("Unsupported file name."),
        }
    }

    pub fn named(&self) -> bool {
        matches!(&self.source, Source::Existing(key) if !key.starts_with('/'))
    }

    pub fn exclusion_count(&self) -> usize {
        self.target.as_ref().map_or(0, |binding| binding.cuts.len())
    }

    pub fn tree(&self) -> bool {
        self.target.as_ref().is_ok_and(|b| b.tree)
    }

    pub fn writable(&self) -> bool {
        self.write
    }

    pub fn resolved(&self) -> bool {
        self.target.is_ok()
    }

    fn substitution(&self, handle: &Handle) -> Option<Substitution> {
        let asked = self.suggestion()?;
        (desktop_path(&asked.path) != self.path()).then(|| Substitution {
            requested: asked.path.clone(),
            granted: handle.path.clone(),
        })
    }
}

impl Family {
    pub fn request(self, rows: Vec<Suggestion>) -> Result<Request> {
        ensure!(self.desk.batch.is_none(), "Batch grants are fixed.");
        ensure!(
            (1..=16).contains(&rows.len()),
            "Request 1–16 files or directories."
        );
        for (i, row) in rows.iter().enumerate() {
            let path = desktop_path(&row.path);
            ensure!(
                path.is_absolute()
                    && !row.path.starts_with("//")
                    && !path
                        .components()
                        .any(|part| part == std::path::Component::ParentDir)
                    && plain(&row.path, 4096)
                    && plain(&row.reason, 512)
                    && !rows[..i]
                        .iter()
                        .any(|prior| desktop_path(&prior.path) == path),
                "Give distinct absolute desktop paths and a short reason for each."
            );
        }
        let (sender, reply) = oneshot::channel();
        let mut pending = self.desk.pending();
        ensure!(
            !pending.contains_key(&self.id),
            "Your family has a file request pending."
        );
        let id = Uuid::new_v4();
        pending.insert(self.id, Pending { id, rows, sender });
        let _ = NOTICES.send(());
        Ok(Request {
            family: self,
            id,
            reply,
        })
    }

    pub fn waiting(self) -> bool {
        self.desk.pending().contains_key(&self.id)
    }

    pub fn review(self) -> Result<Draft> {
        let doc = self.desk.lock()?;
        let initial = self.table(&doc)?.clone();
        for (id, n) in self.desk.counts().values_mut() {
            if *id == self.id {
                *n = initial.grants.len();
            }
        }
        drop(doc);
        let pending = self
            .desk
            .pending()
            .get(&self.id)
            .map(|p| (p.id, p.rows.clone()));
        let (request, rows) = if let Some((id, suggestions)) = pending {
            let paths: Vec<_> = suggestions.iter().map(|s| desktop_path(&s.path)).collect();
            let lookup: Vec<_> = paths.iter().map(PathBuf::as_path).collect();
            let targets = launch::lookup(&self.desk.root, &lookup)?;
            let rows = suggestions
                .into_iter()
                .zip(paths)
                .zip(targets)
                .map(|((suggestion, path), result)| Row {
                    target: result.map_err(|message| Unavailable { path, message }),
                    write: !suggestion.read_only,
                    source: Source::Request(suggestion),
                })
                .collect();
            (Some(id), rows)
        } else {
            let rows = initial
                .grants
                .iter()
                .map(|(name, grant)| Row {
                    source: Source::Existing(name.clone()),
                    target: Ok(grant.binding.clone()),
                    write: grant.write,
                })
                .collect();
            (None, rows)
        };
        Ok(Draft {
            family: self,
            request,
            initial,
            rows,
            removed: Vec::new(),
        })
    }
}

impl Binding {
    pub(super) fn covers(&self, path: &Path) -> bool {
        path.starts_with(&self.path)
            && !self
                .cuts
                .iter()
                .any(|cut| path.starts_with(self.path.join(cut)))
    }
}

impl Draft {
    pub fn family(&self) -> Uuid {
        self.family.id
    }

    pub fn requesting(&self) -> bool {
        self.request.is_some()
    }

    pub fn current(&self) -> bool {
        self.request
            == self
                .family
                .desk
                .pending()
                .get(&self.family.id)
                .map(|p| p.id)
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    fn original(&self) -> &BTreeMap<String, Grant> {
        &self.initial.grants
    }

    pub fn existing(&self, row: &Row) -> Option<&Grant> {
        self.original()
            .values()
            .find(|old| old.path() == row.path())
    }

    pub fn exclusions(&self, row: &Row) -> Result<Vec<PathBuf>> {
        let binding = row
            .target
            .as_ref()
            .map_err(|e| anyhow::Error::msg(e.message.clone()))?;
        launch::current_cuts(self.family, binding)
    }

    pub fn toggle(&mut self, index: usize) {
        if let Some(row) = self.rows.get_mut(index) {
            row.write = !row.write;
        }
    }

    pub fn remove(&mut self, index: usize) {
        if index < self.rows.len() {
            self.removed.push((index, self.rows.remove(index)));
        }
    }

    pub fn undo(&mut self) -> Option<usize> {
        let (index, row) = self.removed.pop()?;
        self.rows.insert(index, row);
        Some(index)
    }

    pub fn retained(&self) -> Option<&Path> {
        if !self.requesting() {
            return None;
        }
        self.removed.iter().find_map(|(_, row)| {
            self.original()
                .values()
                .find(|grant| grant.binding.covers(row.path()))
                .map(Grant::path)
        })
    }

    /// Replace by row, not by path: a correction never mutates a different grant.
    pub fn select(&mut self, index: usize, path: &Path) -> Result<()> {
        ensure!(
            path.to_str().is_some_and(|s| plain(s, 4096)),
            "Unsupported file name."
        );
        let binding = launch::inspect(&self.family.desk.root, path)?;
        if let Some(row) = self.rows.get_mut(index) {
            if self.request.is_none() {
                row.source = Source::Selected;
            }
            row.target = Ok(binding);
        } else {
            ensure!(
                !self.requesting() && index == self.rows.len(),
                "No such row."
            );
            ensure!(index < 64, "At most 64 paths per family.");
            self.rows.push(Row {
                source: Source::Selected,
                write: !binding.read_only,
                target: Ok(binding),
            });
        }
        Ok(())
    }

    /// Preview and commit use the same check. Dropping or substituting a
    /// requested path cannot remove an existing grant.
    pub fn issue(&self, index: usize) -> Option<String> {
        let row = self.rows.get(index)?;
        let binding = match &row.target {
            Ok(binding) => binding,
            Err(error) => return Some(error.message.clone()),
        };
        if row.write && binding.read_only {
            return Some("Read-only. Press Space for [r].".into());
        }
        let overlaps = |b: &Binding| b.covers(&binding.path) || binding.covers(&b.path);
        if self.requesting() {
            for old in self.original().values() {
                if old.path() == row.path() {
                    if &old.binding != binding {
                        return Some("File changed. Select it again in /access.".into());
                    }
                } else if old.binding.covers(&binding.path) {
                    let mode = if old.write { "rw" } else { "r" };
                    return Some(format!(
                        "Already shared via {} [{mode}].",
                        old.path().display()
                    ));
                } else if binding.covers(old.path()) {
                    return Some(format!(
                        "Overlaps {}. Edit existing access in /access.",
                        old.path().display()
                    ));
                }
            }
        }
        self.rows
            .iter()
            .enumerate()
            .find(|(i, other)| *i != index && other.target.as_ref().is_ok_and(overlaps))
            .map(|(_, other)| format!("Overlaps {}. Keep one row.", other.path().display()))
    }

    pub fn first_issue(&self) -> Option<usize> {
        (0..self.rows.len()).find(|&index| self.issue(index).is_some())
    }

    pub fn apply(&self, note: &str) -> Result<()> {
        let mut proposed = if self.requesting() {
            ensure!(!self.rows.is_empty(), "Nothing to approve. Undo or deny.");
            self.initial.clone()
        } else {
            Table::default()
        };
        let mut keys = Vec::with_capacity(self.rows.len());
        for (index, row) in self.rows.iter().enumerate() {
            if let Some(error) = self.issue(index) {
                anyhow::bail!("{}: {error}", row.path().display());
            }
            if self.requesting() {
                proposed.grants.retain(|_, old| old.path() != row.path());
            }
            let key = row.key()?;
            keys.push(key);
            proposed.grants.insert(
                key.to_owned(),
                Grant {
                    binding: row
                        .target
                        .clone()
                        .map_err(|error| anyhow::Error::msg(error.message))?,
                    write: row.write,
                },
            );
        }
        ensure!(proposed.grants.len() <= 64, "At most 64 paths per family.");
        ensure!(self.current(), "The request changed. Reopen /access.");
        // A pure revocation must remain possible even if a source has disappeared.
        if self.requesting()
            || proposed
                .grants
                .iter()
                .any(|(name, grant)| self.original().get(name) != Some(grant))
        {
            launch::validate_batch(self.family, &proposed, |name| {
                self.requesting() && keys.contains(&name)
                    || self.original().get(name) != proposed.grants.get(name)
            })?;
        }

        let mut doc = self.family.desk.lock()?;
        let current = self.family.table(&doc)?;
        let mut pending = self.family.desk.pending();
        proposed.revision = law::advance(
            self.family.id.as_u128(),
            doc.ledger.members[&self.family.thread].as_u128(),
            self.initial.revision,
            current.revision,
            self.request.as_ref().map(Uuid::as_u128),
            pending.get(&self.family.id).map(|p| p.id.as_u128()),
            self.rows.len(),
        )
        .context("File access changed. Reopen /access.")?;
        let count = proposed.grants.len();
        let granted: Vec<_> = keys
            .into_iter()
            .map(|key| proposed.grants[key].handle(key))
            .collect();
        doc.ledger.tables.insert(self.family.id, proposed);
        self.family.desk.publish(&doc)?;
        for (id, n) in self.family.desk.counts().values_mut() {
            if *id == self.family.id {
                *n = count;
            }
        }
        if let Some(p) = pending.remove(&self.family.id) {
            let _ = p.sender.send(Decision::Approved {
                note: message(note),
                substituted: self
                    .rows
                    .iter()
                    .zip(&granted)
                    .filter_map(|(row, handle)| row.substitution(handle))
                    .collect(),
                granted,
            });
        }
        Ok(())
    }

    pub fn decline(&self, note: &str) -> Result<()> {
        let mut pending = self.family.desk.pending();
        ensure!(
            self.request.is_some() && self.request == pending.get(&self.family.id).map(|p| p.id),
            "The request changed. Reopen /access."
        );
        if let Some(p) = pending.remove(&self.family.id) {
            let _ = p.sender.send(Decision::Denied {
                note: message(note),
                granted: [],
            });
        }
        Ok(())
    }
}
