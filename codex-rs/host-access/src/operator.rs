use std::collections::BTreeMap;
use std::path::Path;
use std::sync::LazyLock;
use std::sync::MutexGuard;
use std::sync::PoisonError;

use anyhow::Context;
use anyhow::Result;
use anyhow::ensure;
use serde::Deserialize;
use tokio::sync::broadcast;
use tokio::sync::oneshot;
use uuid::Uuid;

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
    pub alias: String,
    pub path: Option<String>,
    pub reason: String,
    #[serde(default)]
    pub read_only: bool,
}

fn alias_ok(name: &str) -> bool {
    (1..=48).contains(&name.len())
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
}

fn plain(s: &str, max: usize) -> bool {
    !s.trim().is_empty()
        && s.len() <= max
        && !s.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

pub(super) struct Pending {
    id: Uuid,
    rows: Vec<Suggestion>,
    sender: oneshot::Sender<Vec<Handle>>,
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
    reply: oneshot::Receiver<Vec<Handle>>,
}

impl Request {
    pub async fn answer(mut self) -> Result<Vec<Handle>> {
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

pub struct Draft {
    family: Family,
    request: Option<Uuid>,
    suggestions: Vec<Suggestion>,
    initial: Table,
    proposed: Table,
}

impl Family {
    pub fn request(self, rows: Vec<Suggestion>) -> Result<Request> {
        ensure!(
            (1..=16).contains(&rows.len()),
            "Request 1–16 files or directories."
        );
        for (i, row) in rows.iter().enumerate() {
            ensure!(
                alias_ok(&row.alias)
                    && !rows[..i].iter().any(|prior| prior.alias == row.alias)
                    && plain(&row.reason, 512)
                    && row.path.as_deref().is_none_or(|s| plain(s, 4096)),
                "Use distinct simple aliases, plain paths and a short reason per item."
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
        let pending = self.desk.pending();
        let p = pending.get(&self.id);
        Ok(Draft {
            family: self,
            request: p.map(|p| p.id),
            suggestions: p.map_or_else(Vec::new, |p| p.rows.clone()),
            proposed: initial.clone(),
            initial,
        })
    }
}

impl Draft {
    pub fn exclusions(&self, grant: &Grant) -> Result<Vec<std::path::PathBuf>> {
        grant.exclusions(self.family)
    }

    pub fn running(&self) -> usize {
        self.family.running()
    }

    pub fn family(&self) -> Uuid {
        self.family.id
    }
    pub fn suggestions(&self) -> &[Suggestion] {
        &self.suggestions
    }
    pub fn grants(&self) -> &BTreeMap<String, Grant> {
        &self.proposed.grants
    }
    pub fn original(&self) -> &BTreeMap<String, Grant> {
        &self.initial.grants
    }

    pub fn select(&mut self, alias: &str, path: &Path, write: bool) -> Result<()> {
        ensure!(
            alias_ok(alias),
            "Use 1–48 letters, digits, dots, underscores or hyphens, not a leading dot."
        );
        ensure!(
            path.to_str().is_some_and(|s| plain(s, 4096)),
            "Unsupported file name."
        );
        ensure!(
            self.proposed.grants.len() < 64 || self.proposed.grants.contains_key(alias),
            "At most 64 paths per family."
        );
        let binding = launch::inspect(&self.family.desk.root, path)?;
        ensure!(
            !write || !binding.read_only,
            "Desktop startup files can only be shared read-only."
        );
        ensure!(
            self.proposed.grants.iter().all(|(name, g)| name == alias
                || !(g.binding.path.starts_with(&binding.path)
                    || binding.path.starts_with(&g.binding.path))
                || g.binding
                    .cuts
                    .iter()
                    .any(|cut| binding.path.starts_with(g.binding.path.join(cut)))
                || binding
                    .cuts
                    .iter()
                    .any(|cut| g.binding.path.starts_with(binding.path.join(cut)))),
            "Overlapping grants. Remove the other handle first."
        );
        self.proposed
            .grants
            .insert(alias.to_owned(), Grant { binding, write });
        Ok(())
    }

    pub fn remove(&mut self, alias: &str) {
        self.proposed.grants.remove(alias);
    }

    pub fn apply(mut self) -> Result<()> {
        let selected = self
            .proposed
            .grants
            .iter()
            .filter_map(|(name, grant)| {
                (self.initial.grants.get(name) != Some(grant)).then_some(grant)
            })
            .collect::<Vec<_>>();
        launch::validate_batch(&self.family.desk.root, &selected)?;
        let mut doc = self.family.desk.lock()?;
        let current = self.family.table(&doc)?;
        self.proposed.revision = law::advance(
            self.family.id.as_u128(),
            doc.ledger.members[&self.family.thread].as_u128(),
            self.initial.revision,
            current.revision,
        )
        .context("File access changed. Reopen /access.")?;

        let mut pending = self.family.desk.pending();
        ensure!(
            self.request == pending.get(&self.family.id).map(|p| p.id),
            "The request changed. Reopen /access."
        );
        let reply = self.proposed.handles();
        doc.ledger.tables.insert(self.family.id, self.proposed);
        self.family.desk.publish(&doc)?;
        for (id, n) in self.family.desk.counts().values_mut() {
            if *id == self.family.id {
                *n = reply.len();
            }
        }
        if let Some(p) = pending.remove(&self.family.id) {
            let _ = p.sender.send(reply);
        }
        Ok(())
    }

    pub fn decline(self) -> Result<()> {
        let mut pending = self.family.desk.pending();
        ensure!(
            self.request.is_some() && self.request == pending.get(&self.family.id).map(|p| p.id),
            "The request changed. Reopen /access."
        );
        if let Some(p) = pending.remove(&self.family.id) {
            let _ = p.sender.send(Vec::new());
        }
        Ok(())
    }
}
