use std::collections::BTreeMap;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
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

use crate::Access;
use crate::Binding;
use crate::Desk;
use crate::Family;
use crate::Grant;
use crate::Handle;
use crate::Snapshot;
use crate::Table;
use crate::admin;
use crate::admin::CreationMode;
use crate::admin::Original;
use crate::launch;
use crate::launch::LookupFailure;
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
    #[serde(default, alias = "read_only", deserialize_with = "requested_access")]
    pub access: Access,
    #[serde(default)]
    pub admin: bool,
}

// Live chats may still have a read_only request in context.
fn requested_access<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Access, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Input {
        Current(Access),
        Legacy(bool),
    }
    Ok(match Input::deserialize(d)? {
        Input::Current(a) => a,
        Input::Legacy(read_only) => Access::file(!read_only),
    })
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
    Installed {
        paths: Vec<String>,
    },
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
    install: Option<u64>,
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
    unavailable: BTreeMap<PathBuf, &'static str>,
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
    problem: LookupFailure,
}

enum Issue<'a> {
    Lookup(&'static str),
    ReadOnly,
    Covered(&'a Grant),
    Contains(&'a Path),
    Overlap(&'a Path),
}

impl Issue<'_> {
    fn reason(&self) -> &'static str {
        match self {
            Self::Lookup(reason) => reason,
            Self::ReadOnly => "Read-only.",
            Self::Covered(_) => "Already shared through a folder.",
            Self::Contains(_) => "Overlaps an existing grant.",
            Self::Overlap(_) => "Overlaps another request row.",
        }
    }

    fn operator_message(&self) -> String {
        match self {
            Self::Lookup(reason) => (*reason).into(),
            Self::ReadOnly => "Read-only. Press Space for [r].".into(),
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
    pub access: Access,
    pub admin: bool,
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
        if self.snapshot() {
            return 0;
        }
        self.target.as_ref().map_or(0, |binding| binding.cuts.len())
    }

    pub fn tree(&self) -> bool {
        self.target.as_ref().is_ok_and(|b| b.tree)
    }

    pub fn writable(&self) -> bool {
        self.access == Access::Edit
    }

    pub fn can_create(&self) -> bool {
        self.target.as_ref().is_err_and(|e| {
            matches!(
                e.problem,
                LookupFailure::Missing | LookupFailure::Unreadable
            )
        })
    }

    fn snapshot(&self) -> bool {
        self.admin || self.access == Access::List
    }

    fn covers(&self, other: &Path) -> bool {
        !self.snapshot() && self.target.as_ref().is_ok_and(|b| b.covers(other))
    }

    pub fn label(&self) -> String {
        self.access.badge(self.admin)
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
            ensure!(
                row.admin || row.access != Access::Create,
                "New files require admin: true."
            );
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
        self.enqueue(rows, None)
    }

    pub fn request_install(self) -> Result<Request> {
        ensure!(self.desk.batch.is_none(), "Batch grants are fixed.");
        let revision = self
            .with_table(|_, t| (!t.changes().is_empty()).then_some(t.revision))?
            .context("No pending system edits.")?;
        self.enqueue(Vec::new(), Some(revision))
    }

    fn enqueue(self, rows: Vec<Suggestion>, install: Option<u64>) -> Result<Request> {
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
            install,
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
                *n = initial.len();
            }
        }
        drop(doc);
        let pending = self
            .desk
            .pending()
            .get(&self.id)
            .map(|p| (p.ticket, p.rows.clone()));
        let view = launch::project(self, &initial)?;
        let unavailable = initial
            .grants
            .iter()
            .filter_map(|(key, grant)| {
                view.binding(key)
                    .err()
                    .map(|reason| (grant.path().to_owned(), reason))
            })
            .collect();
        let (request, rows) = if let Some((ticket, suggestions)) = pending {
            let paths: Vec<_> = suggestions.iter().map(|s| desktop_path(&s.path)).collect();
            let lookup: Vec<_> = paths.iter().map(PathBuf::as_path).collect();
            let targets = launch::lookup(&self.desk.root, &lookup)?;
            let rows = suggestions
                .into_iter()
                .zip(paths)
                .zip(targets)
                .map(|((suggestion, path), result)| Row {
                    target: result.map_err(|problem| Unavailable { path, problem }),
                    access: suggestion.access,
                    admin: suggestion.admin,
                    source: Source::Request(suggestion),
                })
                .collect();
            (Some(ticket), rows)
        } else {
            let mut rows: Vec<_> = initial
                .grants
                .iter()
                .map(|(name, grant)| Row {
                    source: Source::Existing(name.clone()),
                    // Show the file at the name today. Never refresh a folder's
                    // saved mount cuts by opening the management popup.
                    target: Ok(view
                        .binding(name)
                        .ok()
                        .filter(|b| !b.tree)
                        .unwrap_or(&grant.binding)
                        .clone()),
                    access: Access::file(grant.write),
                    admin: false,
                })
                .collect();
            let paths = initial.snapshots.keys().map(Path::new).collect::<Vec<_>>();
            let lookup = launch::lookup(&self.desk.root, &paths)?;
            for ((name, item), target) in initial.snapshots.iter().zip(lookup) {
                rows.push(Row {
                    source: Source::Existing(name.clone()),
                    target: target.map_err(|problem| Unavailable {
                        path: PathBuf::from(name),
                        problem,
                    }),
                    access: item.access(),
                    admin: item.admin(),
                });
            }
            (None, rows)
        };
        Ok(Draft {
            family: self,
            request,
            initial,
            unavailable,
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

    pub fn previous(&self, row: &Row) -> Option<String> {
        if self.unavailable.contains_key(row.path()) {
            return None;
        }
        let label = if let Some(s) = row
            .path()
            .to_str()
            .and_then(|path| self.initial.snapshots.get(path))
        {
            s.access().badge(s.admin())
        } else {
            let old = self
                .original()
                .values()
                .find(|old| old.path() == row.path())?;
            Access::file(old.write).badge(false)
        };
        (self.requesting() || row.label() != label).then_some(label)
    }

    pub fn exclusions(&self, row: &Row) -> Result<Vec<PathBuf>> {
        if row.snapshot() {
            return Ok(Vec::new());
        }
        let binding = row
            .target
            .as_ref()
            .map_err(|e| anyhow::Error::msg(e.problem.message()))?;
        launch::current_cuts(self.family, binding)
    }

    pub fn toggle(&mut self, index: usize) {
        if let Some(row) = self.rows.get_mut(index) {
            row.access = Access::file(row.access == Access::Read);
        }
    }

    pub fn toggle_admin(&mut self, index: usize) {
        if let Some(row) = self.rows.get_mut(index) {
            row.admin = !row.admin;
            if row.access == Access::Create {
                row.access = Access::Edit;
            } else if row.tree() && row.admin {
                row.access = Access::List;
            }
        }
    }

    pub fn create(&mut self, index: usize) {
        if let Some(row) = self.rows.get_mut(index)
            && row.can_create()
        {
            row.admin = true;
            row.access = Access::Create;
        }
    }

    pub fn list_only(&mut self, index: usize) {
        if let Some(row) = self.rows.get_mut(index)
            && (row.tree() || !row.resolved())
        {
            row.access = Access::List;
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
                .find(|grant| {
                    !self.unavailable.contains_key(grant.path()) && grant.binding.covers(row.path())
                })
                .map(Grant::path)
        })
    }

    /// Replace by row, not by path: a correction never mutates a different grant.
    pub fn select(&mut self, index: usize, path: &Path) -> Result<()> {
        ensure!(
            path.to_str().is_some_and(|s| plain(s, 4096)),
            "Unsupported file name."
        );
        ensure!(
            self.rows
                .get(index)
                .is_none_or(|r| self.kept_snapshot(r).is_none_or(|s| s.change().is_none())),
            "Install or remove the edited copy first."
        );
        let result = launch::lookup(&self.family.desk.root, &[path])?
            .pop()
            .context("No file selected")?;
        if let Err(problem) = result
            && !matches!(problem, LookupFailure::Unreadable | LookupFailure::Missing)
        {
            anyhow::bail!("{}", problem.message());
        }
        let target = result.map_err(|problem| Unavailable {
            path: path.to_owned(),
            problem,
        });
        if let Some(row) = self.rows.get_mut(index) {
            if self.request.is_none() {
                row.source = Source::Selected;
            }
            row.target = target;
        } else {
            ensure!(
                !self.requesting() && index == self.rows.len(),
                "No such row."
            );
            ensure!(index < 64, "At most 64 paths per family.");
            self.rows.push(Row {
                source: Source::Selected,
                access: Access::file(target.as_ref().is_ok_and(|b| !b.read_only)),
                admin: false,
                target,
            });
        }
        Ok(())
    }

    /// Only the operator sees the paths behind conflicts.
    fn check(&self, index: usize) -> Result<(), Issue<'_>> {
        let row = &self.rows[index];
        if self.kept_snapshot(row).is_none() {
            if matches!(row.source, Source::Existing(_))
                && self.unavailable.contains_key(row.path())
                && self.kept_grant(row).is_none()
            {
                return Err(Issue::Lookup("Reselect the path before editing access."));
            }
            if row.snapshot()
                && (!row.path().is_absolute()
                    || row.path().components().collect::<PathBuf>().as_os_str()
                        != row.path().as_os_str())
            {
                return Err(Issue::Lookup(
                    "Use a full path without redundant separators or dots.",
                ));
            }
            if row.snapshot() && row.named() {
                return Err(Issue::Lookup("Reselect the path to take a snapshot."));
            }
            if row.access == Access::Create && (!row.admin || !row.can_create()) {
                return Err(Issue::Lookup("Create needs a new file name."));
            }
            match &row.target {
                Err(e)
                    if !row.admin
                        || !matches!(e.problem, LookupFailure::Unreadable)
                            && row.access != Access::Create =>
                {
                    return Err(Issue::Lookup(e.problem.message()));
                }
                Ok(b) if row.access == Access::List && !b.tree => {
                    return Err(Issue::Lookup("[ls] needs a directory."));
                }
                Ok(b) if row.admin && b.tree && row.access != Access::List => {
                    return Err(Issue::Lookup("Root folders support [ls] only."));
                }
                Ok(b) if !row.admin && row.writable() && b.read_only => {
                    return Err(Issue::ReadOnly);
                }
                _ => {}
            }
            if self
                .initial
                .snapshots
                .get(row.key().unwrap_or_default())
                .is_some_and(|s| s.change().is_some())
            {
                return Err(Issue::Lookup(
                    "Pending edits. Install them or revoke this copy first.",
                ));
            }
        }
        if self.requesting() {
            for old in self.original().values() {
                if old.path() == row.path() {
                    // This approval explicitly selects the current object.
                    continue;
                }
                if old.binding.covers(row.path()) && row.access != Access::List {
                    if self.unavailable.contains_key(old.path()) {
                        return Err(Issue::Contains(old.path()));
                    }
                    return Err(Issue::Covered(old));
                }
                if row.covers(old.path()) {
                    return Err(Issue::Contains(old.path()));
                }
            }
            for (name, old) in self.initial.snapshots.iter() {
                let path = Path::new(name);
                if !matches!(old, Snapshot::Listing { .. })
                    && row.path() != path
                    && row.covers(path)
                {
                    return Err(Issue::Contains(path));
                }
            }
        }
        if let Some((_, other)) = self.rows.iter().enumerate().find(|(i, other)| {
            *i != index
                && (other.path() == row.path()
                    || row.access != Access::List && other.covers(row.path())
                    || other.access != Access::List && row.covers(other.path()))
        }) {
            return Err(Issue::Overlap(other.path()));
        }
        Ok(())
    }

    fn kept_grant(&self, row: &Row) -> Option<&Grant> {
        let Source::Existing(key) = &row.source else {
            return None;
        };
        self.original()
            .get(key)
            .filter(|old| !row.snapshot() && old.write == row.writable())
    }

    fn kept_snapshot(&self, row: &Row) -> Option<&Snapshot> {
        let Source::Existing(key) = &row.source else {
            return None;
        };
        self.initial
            .snapshots
            .get(key)
            .filter(|item| item.access() == row.access && item.admin() == row.admin)
    }

    pub fn issue(&self, index: usize) -> Option<String> {
        self.rows.get(index)?;
        self.check(index).err().map(|e| e.operator_message())
    }

    /// A missing old grant is informative, not a veto over other edits.
    pub fn notice(&self, index: usize) -> Option<String> {
        let row = self.rows.get(index)?;
        self.issue(index).or_else(|| {
            let reason = self.unavailable.get(row.path())?;
            match row.source {
                Source::Existing(_) => Some(format!("{reason} Enter reselects · Del removes")),
                Source::Request(_) => Some(format!("{reason} Approve to share the current path.")),
                Source::Selected => None,
            }
        })
    }

    pub fn grant_count(&self) -> usize {
        (0..self.rows.len())
            .filter(|&i| self.check(i).is_ok())
            .count()
    }

    pub fn first_issue(&self) -> Option<usize> {
        (0..self.rows.len()).find(|&index| self.check(index).is_err())
    }

    pub fn installing(&self) -> bool {
        self.request.is_some_and(|t| t.install.is_some())
    }

    pub fn edited(&self) -> bool {
        self.initial.len() != self.rows.len()
            || self.rows.iter().any(|row| match &row.source {
                Source::Existing(_) => {
                    self.kept_snapshot(row).is_none() && self.kept_grant(row).is_none()
                }
                _ => true,
            })
    }

    pub fn discards_edits(&self) -> bool {
        !self.requesting()
            && self.initial.snapshots.iter().any(|(name, item)| {
                item.change().is_some()
                    && !self.rows.iter().any(|row| {
                        row.key().ok() == Some(name.as_str()) && self.kept_snapshot(row).is_some()
                    })
            })
    }

    pub fn changes(&self) -> impl Iterator<Item = (&str, &str, &str, Option<CreationMode>)> {
        self.initial.snapshots.iter().filter_map(|(path, item)| {
            let change = item.change()?;
            let (before, mode) = match change.original {
                Original::Existing { before } => (before.text.as_str(), None),
                Original::Absent { mode, .. } => ("", Some(*mode)),
            };
            Some((path.as_str(), before, change.after, mode))
        })
    }

    // The mode belongs only to this review; it is never a model argument.
    pub fn creation_mode(&mut self, path: &str, choice: CreationMode) {
        if let Some(Snapshot::Edit {
            original: Original::Absent { mode, .. },
            ..
        }) = Arc::make_mut(&mut self.initial.snapshots).get_mut(path)
        {
            *mode = choice;
        }
    }

    pub fn install(&self) -> Result<()> {
        ensure!(
            self.installing() || !self.edited(),
            "Apply the access changes first."
        );
        let shown = self.initial.revision;
        let expected = self.request.map(|t| t.install);
        ensure!(
            expected.is_none() || expected == Some(Some(shown)),
            "Edits changed. Request a new review."
        );
        ensure!(
            self.current() && self.family.with_table(|_, t| t.revision == shown)?,
            "The review changed. Reopen /access."
        );
        let changes = self.initial.changes();
        let helper = admin::Helper::for_install(self.family.desk, &changes)?;
        let mut doc = self.family.desk.lock()?;
        let mut table = self.family.table(&doc)?.clone();
        let mut pending = self.family.desk.pending();
        let pending_id = pending.get(&self.family.id).map(|p| p.ticket.id.as_u128());
        let next = table
            .revision
            .checked_add(1)
            .context("Revision exhausted")?;
        let versions = helper.install(
            self.family
                .desk
                .root
                .parent()
                .context("Missing Host profile")?,
            self.request.map(|ticket| ticket.id.as_u128()),
            pending_id,
            shown,
            table.revision,
            &changes,
        )?;
        let mut paths = Vec::new();
        for (name, version) in versions {
            let Some(Snapshot::Edit { original, text }) =
                Arc::make_mut(&mut table.snapshots).get_mut(&name)
            else {
                anyhow::bail!("Reopen Host to check the installation.")
            };
            *original = Original::Existing {
                before: admin::Image {
                    text: text.clone(),
                    version,
                },
            };
            paths.push(crate::destination(&name));
        }
        table.revision = next;
        doc.ledger.tables.insert(self.family.id, table);
        self.family
            .desk
            .publish(&doc)
            .context("Installed. Reopen Host to reset the working copies.")?;
        if let Some(p) = pending.remove(&self.family.id) {
            let _ = p.sender.send(Decision::Installed { paths });
        }
        Ok(())
    }

    fn collect(&self) -> Result<admin::Captures> {
        let mut captures = BTreeMap::new();
        for admin in [false, true] {
            let mut targets = BTreeMap::new();
            for (i, row) in self.rows.iter().enumerate() {
                if row.admin == admin
                    && row.snapshot()
                    && self.kept_snapshot(row).is_none()
                    && self.check(i).is_ok()
                {
                    let identity = row.target.as_ref().ok().map(|b| b.identity.as_str());
                    targets.insert(row.key()?.to_owned(), (row.access, identity));
                }
            }
            captures.extend(admin::capture(self.family.desk, &targets, admin)?);
        }
        Ok(captures)
    }

    pub fn apply(&self, note: &str) -> Result<()> {
        ensure!(!self.installing(), "Review system changes first.");
        ensure!(self.current(), "The request changed. Reopen /access.");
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
        let mut snapshots = self.collect()?;
        for (index, row) in self.rows.iter().enumerate() {
            let key = row.key()?;
            let capture = match self.check(index) {
                Err(issue) => Err(issue),
                Ok(()) if !row.snapshot() => Ok(None),
                Ok(()) => match self.kept_snapshot(row) {
                    Some(old) => Ok(Some(old.clone())),
                    None => snapshots
                        .remove(key)
                        .context("Missing file result")?
                        .map(Some)
                        .map_err(Issue::Lookup),
                },
            };
            let captured = match capture {
                Ok(result) => result,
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
            if self.requesting() {
                proposed.grants.retain(|_, old| old.path() != row.path());
                Arc::make_mut(&mut proposed.snapshots).remove(key);
            }
            if let Some(old) = self.kept_grant(row) {
                proposed.grants.insert(key.to_owned(), old.clone());
                continue;
            }
            let handle = if let Some(item) = captured {
                let handle = item.handle(key);
                Arc::make_mut(&mut proposed.snapshots).insert(key.to_owned(), item);
                handle
            } else {
                let binding = row.target.as_ref().ok().context("Missing binding")?;
                let grant = Grant {
                    binding: binding.clone(),
                    write: row.writable(),
                };
                validate.push(key);
                let handle = grant.handle(key, None);
                proposed.grants.insert(key.to_owned(), grant);
                handle
            };
            if self.requesting() {
                substituted.extend(row.substitution(&handle));
                granted.push(handle);
            }
        }
        ensure!(proposed.len() <= 64, "At most 64 paths per family.");
        ensure!(self.current(), "The request changed. Reopen /access.");
        // Neither a pure revocation nor an error-only reply needs a mount.
        if !validate.is_empty()
            || proposed.snapshots != self.initial.snapshots
                && proposed
                    .snapshots
                    .values()
                    .any(|s| s.access() != Access::List)
        {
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
            let count = proposed.len();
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
