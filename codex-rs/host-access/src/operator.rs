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

#[derive(Debug, Serialize)]
pub struct FileError {
    path: String,
    error: &'static str,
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
        #[serde(skip_serializing_if = "Vec::is_empty")]
        errors: Vec<FileError>,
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

/// Identity of the call, independent of the reviewing thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ticket {
    id: Uuid,
    thread: Uuid,
}

impl Ticket {
    pub fn issued_by(self, family: Family) -> bool {
        self.thread == family.thread
    }
}

pub(super) struct Pending {
    ticket: Ticket,
    deferred: bool,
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
            .is_some_and(|p| p.ticket.id == self.id)
        {
            pending.remove(&self.family.id);
            let _ = NOTICES.send(());
        }
    }
}

#[derive(Clone)]
pub struct Draft {
    family: Family,
    request: Option<Ticket>,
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
    message: &'static str,
}

enum Issue<'a> {
    Lookup(&'static str),
    ReadOnly,
    Changed,
    Covered(&'a Grant),
    Contains(&'a Path),
    Overlap(&'a Path),
}

impl Issue<'_> {
    fn reason(&self) -> &'static str {
        match self {
            Self::Lookup(reason) => reason,
            Self::ReadOnly => "Read-only.",
            Self::Changed => "Previously shared file changed.",
            Self::Covered(_) => "Already shared through a folder.",
            Self::Contains(_) => "Overlaps an existing grant.",
            Self::Overlap(_) => "Overlaps another request row.",
        }
    }

    fn operator_message(&self) -> String {
        match self {
            Self::Lookup(reason) => (*reason).into(),
            Self::ReadOnly => "Read-only. Press Space for [r].".into(),
            Self::Changed => "File changed. Select it again in /access.".into(),
            Self::Covered(old) => {
                let mode = if old.write { "rw" } else { "r" };
                format!("Already shared via {} [{mode}].", old.path().display())
            }
            Self::Contains(path) => format!(
                "Overlaps {}. Edit existing access in /access.",
                path.display()
            ),
            Self::Overlap(path) => format!("Overlaps {}. Keep one row.", path.display()),
        }
    }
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
        let ticket = Ticket {
            id,
            thread: self.thread,
        };
        pending.insert(
            self.id,
            Pending {
                ticket,
                deferred: false,
                rows,
                sender,
            },
        );
        let _ = NOTICES.send(());
        Ok(Request {
            family: self,
            id,
            reply,
        })
    }

    pub fn pending_request(self) -> Option<Ticket> {
        self.desk.pending().get(&self.id).map(|p| p.ticket)
    }

    /// Later applies to just this call, including when another family member
    /// opens the same table. A successor starts with a fresh notice.
    pub fn defer(self, ticket: Ticket) {
        if let Some(pending) = self.desk.pending().get_mut(&self.id)
            && pending.ticket == ticket
        {
            pending.deferred = true;
        }
    }

    pub fn awaiting_presentation(self, ticket: Ticket) -> bool {
        self.desk
            .pending()
            .get(&self.id)
            .is_some_and(|pending| pending.ticket == ticket && !pending.deferred)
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
            .map(|p| (p.ticket, p.rows.clone()));
        let (request, rows) = if let Some((ticket, suggestions)) = pending {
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
            (Some(ticket), rows)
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

    pub fn ticket(&self) -> Option<Ticket> {
        self.request
    }

    pub fn current(&self) -> bool {
        self.request == self.family.pending_request()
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
            .map_err(|e| anyhow::Error::msg(e.message))?;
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

    /// Only the operator sees the paths behind conflicts.
    fn check(&self, index: usize) -> Result<&Binding, Issue<'_>> {
        let row = &self.rows[index];
        let binding = row.target.as_ref().map_err(|e| Issue::Lookup(e.message))?;
        if row.write && binding.read_only {
            return Err(Issue::ReadOnly);
        }
        if self.requesting() {
            for old in self.original().values() {
                if old.path() == row.path() {
                    if &old.binding != binding {
                        return Err(Issue::Changed);
                    }
                } else if old.binding.covers(&binding.path) {
                    return Err(Issue::Covered(old));
                } else if binding.covers(old.path()) {
                    return Err(Issue::Contains(old.path()));
                }
            }
        }
        let overlaps = |b: &Binding| b.covers(&binding.path) || binding.covers(&b.path);
        if let Some((_, other)) = self
            .rows
            .iter()
            .enumerate()
            .find(|(i, other)| *i != index && other.target.as_ref().is_ok_and(overlaps))
        {
            return Err(Issue::Overlap(other.path()));
        }
        Ok(binding)
    }

    pub fn issue(&self, index: usize) -> Option<String> {
        self.rows.get(index)?;
        self.check(index).err().map(|e| e.operator_message())
    }

    pub fn grant_count(&self) -> usize {
        (0..self.rows.len())
            .filter(|&i| self.check(i).is_ok())
            .count()
    }

    pub fn first_issue(&self) -> Option<usize> {
        (0..self.rows.len()).find(|&index| self.check(index).is_err())
    }

    pub fn apply(&self, note: &str) -> Result<()> {
        let mut proposed = if self.requesting() {
            ensure!(!self.rows.is_empty(), "Nothing to approve. Undo or deny.");
            self.initial.clone()
        } else {
            Table::default()
        };
        let mut validate = Vec::new();
        let mut granted = Vec::new();
        let mut substituted = Vec::new();
        let mut errors = Vec::new();
        for (index, row) in self.rows.iter().enumerate() {
            let binding = match self.check(index) {
                Ok(binding) => binding,
                Err(issue) => {
                    let Some(asked) = row.suggestion() else {
                        anyhow::bail!("{}: {}", row.path().display(), issue.operator_message());
                    };
                    errors.push(FileError {
                        path: asked.path.clone(),
                        error: issue.reason(),
                    });
                    continue;
                }
            };
            let key = row.key()?;
            let grant = Grant {
                binding: binding.clone(),
                write: row.write,
            };
            if self.requesting() {
                proposed.grants.retain(|_, old| old.path() != row.path());
                let handle = grant.handle(key);
                substituted.extend(row.substitution(&handle));
                granted.push(handle);
            }
            if self.requesting() || self.original().get(key) != Some(&grant) {
                validate.push(key);
            }
            proposed.grants.insert(key.to_owned(), grant);
        }
        ensure!(proposed.grants.len() <= 64, "At most 64 paths per family.");
        ensure!(self.current(), "The request changed. Reopen /access.");
        // Neither a pure revocation nor an error-only reply needs a mount.
        if !validate.is_empty() {
            launch::validate_batch(self.family, &proposed, |key| validate.contains(&key))?;
        }

        let mut doc = self.family.desk.lock()?;
        let current = self.family.table(&doc)?;
        let mut pending = self.family.desk.pending();
        proposed.revision = law::advance(
            self.family.id.as_u128(),
            doc.ledger.members[&self.family.thread].as_u128(),
            self.initial.revision,
            current.revision,
            self.request.map(|ticket| ticket.id.as_u128()),
            pending.get(&self.family.id).map(|p| p.ticket.id.as_u128()),
            self.rows.len(),
        )
        .context("File access changed. Reopen /access.")?;
        if !self.requesting() || !granted.is_empty() {
            let count = proposed.grants.len();
            doc.ledger.tables.insert(self.family.id, proposed);
            self.family.desk.publish(&doc)?;
            for (id, n) in self.family.desk.counts().values_mut() {
                if *id == self.family.id {
                    *n = count;
                }
            }
        }
        if let Some(p) = pending.remove(&self.family.id) {
            let _ = p.sender.send(Decision::Approved {
                note: message(note),
                granted,
                substituted,
                errors,
            });
        }
        Ok(())
    }

    pub fn decline(&self, note: &str) -> Result<()> {
        let mut pending = self.family.desk.pending();
        ensure!(
            self.request.is_some()
                && self.request == pending.get(&self.family.id).map(|p| p.ticket),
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
