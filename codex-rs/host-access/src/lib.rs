//! The embedded Host has one operator and one execution boundary. Neither
//! ordinary land RPC nor a serialized prompt can carry the operator channel.
mod admin;
mod batch;
mod launch;
mod law;
mod operator;

use std::collections::BTreeMap;
use std::fs;
use std::fs::File;
use std::io::ErrorKind;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::OnceLock;

pub use admin::Access;
pub use admin::CreationMode;
use admin::Snapshot;
use admin::Snapshots;
use anyhow::Context;
use anyhow::Result;
use anyhow::ensure;
pub use batch::Batch;
pub use batch::batch;
pub use launch::Action;
pub use launch::CopyFailure;
pub use launch::Outcome;
pub use launch::Read;
pub use launch::Save;
pub use launch::Shell;
pub use operator::Decision;
pub use operator::Draft;
pub use operator::Request;
pub use operator::Row;
pub use operator::Suggestion;
pub use operator::Ticket;
pub use operator::desktop_path;
pub use operator::subscribe;
use serde::Deserialize;
use serde::Serialize;
use tempfile::NamedTempFile;
use uuid::Uuid;

/// One controller per private embedded UI. The ledger lock also coordinates
/// other Host windows. No model payload or approval is stored in the ledger.
static DESK: OnceLock<Desk> = OnceLock::new();

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ledger {
    members: BTreeMap<Uuid, Uuid>,
    tables: BTreeMap<Uuid, Table>,
}

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Table {
    revision: u64,
    // Absolute keys mirror the desktop. A single relative component is a
    // private name issued by an earlier Host or an explicit batch alias.
    grants: BTreeMap<String, Grant>,
    #[serde(skip)]
    snapshots: Arc<Snapshots>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Grant {
    binding: Binding,
    write: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    path: PathBuf,
    tree: bool,
    identity: String,
    read_only: bool,
    cuts: Vec<PathBuf>,
}

/// The handle shown to the model is the exact mount destination.
fn destination(key: &str) -> String {
    match key {
        "/" => "/files".into(),
        path if path.starts_with('/') => format!("/files{path}"),
        name => format!("/files/{name}"),
    }
}

#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct Handle {
    pub path: String,
    pub tree: bool,
    pub write: bool,
    #[serde(flatten)]
    details: Option<Details>,
}

#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(untagged)]
enum Details {
    Snapshot(admin::Description),
    Unavailable { unavailable: &'static str },
}

impl Table {
    fn len(&self) -> usize {
        self.grants.len() + self.snapshots.len()
    }

    fn changes(&self) -> BTreeMap<&str, admin::Change<'_>> {
        self.snapshots
            .iter()
            .filter_map(|(name, snapshot)| snapshot.change().map(|change| (name.as_str(), change)))
            .collect()
    }
}

impl Grant {
    fn handle(&self, key: &str, unavailable: Option<&'static str>) -> Handle {
        Handle {
            path: destination(key),
            tree: self.tree(),
            write: self.write,
            details: unavailable.map(|unavailable| Details::Unavailable { unavailable }),
        }
    }
    pub fn path(&self) -> &Path {
        &self.binding.path
    }
    pub fn tree(&self) -> bool {
        self.binding.tree
    }
    pub fn writable(&self) -> bool {
        self.write
    }
}

struct Desk {
    root: PathBuf,
    instructions: Option<PathBuf>,
    batch: Option<Batch>,
    // Another controller's subsequent revision can invalidate copies,
    // but never inherits them or restores them from the ledger.
    window: Mutex<BTreeMap<Uuid, (u64, Arc<Snapshots>)>>,
    pending: Mutex<BTreeMap<Uuid, operator::Pending>>,
    jobs: Mutex<BTreeMap<Uuid, tokio::sync::broadcast::Sender<()>>>,
    counts: Mutex<BTreeMap<Uuid, (Uuid, usize)>>,
}

fn private_dir(path: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)?;
    ensure!(
        path.canonicalize()? == path,
        "Indirect Host state directory"
    );
    Ok(())
}

struct Locked {
    _lock: File,
    ledger: Ledger,
}

impl Desk {
    fn root(home: &Path) -> PathBuf {
        home.join("host-files-v1")
    }

    fn new(home: &Path) -> Self {
        Self {
            root: Self::root(home),
            instructions: None,
            batch: None,
            window: Mutex::default(),
            pending: Mutex::default(),
            jobs: Mutex::default(),
            counts: Mutex::default(),
        }
    }

    fn lock(&self) -> Result<Locked> {
        ensure!(self.batch.is_none(), "Batch grants are fixed.");
        private_dir(&self.root)?;
        let lock = File::options()
            .mode(0o600)
            .create(true)
            .append(true)
            .open(self.root.join("lock"))?;
        lock.lock()?;
        let mut ledger: Ledger = match File::open(self.root.join("families.json")) {
            Ok(file) => serde_json::from_reader(file)?,
            Err(e) if e.kind() == ErrorKind::NotFound => Ledger::default(),
            Err(e) => return Err(e.into()),
        };
        let mut window = self
            .window
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        window.retain(|id, (revision, copies)| {
            if let Some(table) = ledger.tables.get_mut(id)
                && table.revision == *revision
            {
                table.snapshots = Arc::clone(copies);
                true
            } else {
                false
            }
        });
        for table in ledger.tables.values() {
            for (key, grant) in &table.grants {
                ensure!(
                    operator::alias_ok(key)
                        || (grant.path().is_absolute() && grant.path().to_str() == Some(key)),
                    "Invalid Host file mapping"
                );
            }
        }
        Ok(Locked {
            _lock: lock,
            ledger,
        })
    }

    fn publish(&self, locked: &Locked) -> Result<()> {
        let mut file = NamedTempFile::new_in(&self.root)?;
        serde_json::to_writer(&mut file, &locked.ledger)?;
        file.as_file().sync_all()?;
        file.persist(self.root.join("families.json"))?;
        File::open(&self.root)?.sync_all()?;
        let mut window = self
            .window
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (id, table) in &locked.ledger.tables {
            if table.snapshots.is_empty() {
                window.remove(id);
            } else {
                window.insert(*id, (table.revision, Arc::clone(&table.snapshots)));
            }
        }
        Ok(())
    }

    fn counts(&self) -> MutexGuard<'_, BTreeMap<Uuid, (Uuid, usize)>> {
        self.counts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn join(&self, thread: Uuid, source: Option<Uuid>, resume: bool) -> Result<()> {
        let mut doc = self.lock()?;
        let prior = doc.ledger.members.get(&thread).copied();
        let origin = match source {
            None => Some(thread),
            Some(parent) => doc.ledger.members.get(&parent).copied(),
        };
        let family = law::join(resume, prior.map(|id| id.as_u128()), origin.map(|id| id.as_u128()))
            .map(Uuid::from_u128)
            .context("This Host chat has no file-access record. Start a new Host chat. Its old transcript is preserved.")?;
        if !resume {
            if source.is_none() {
                ensure!(
                    doc.ledger.tables.insert(family, Table::default()).is_none(),
                    "Duplicate Host family"
                );
            }
            doc.ledger.members.insert(thread, family);
        }
        let table = doc
            .ledger
            .tables
            .get(&family)
            .context("Missing Host family")?;
        if !resume {
            self.publish(&doc)?;
        }
        self.counts().insert(thread, (family, table.len()));
        Ok(())
    }
}

/// A process with a Host ledger must never issue ordinary desktop tools,
/// including while a second thread is being initialized.
pub fn governed() -> bool {
    DESK.get().is_some()
}

pub fn attach(home: &Path, thread: &str, source: Option<&str>, resume: bool) -> Result<()> {
    attach_with_instructions(home, thread, source, resume, None)
}

pub fn attach_with_instructions(
    home: &Path,
    thread: &str,
    source: Option<&str>,
    resume: bool,
    instructions: Option<&Path>,
) -> Result<()> {
    let desk = DESK.get_or_init(|| Desk {
        instructions: instructions.map(Path::to_owned),
        ..Desk::new(home)
    });
    ensure!(
        desk.instructions.as_deref() == instructions,
        "Host instruction audience changed"
    );
    ensure!(desk.root == Desk::root(home), "Host profile changed");
    let thread = thread.parse()?;
    if let Some(batch) = &desk.batch {
        let mut owners = desk.counts();
        ensure!(
            owners.is_empty() && source.is_none() && !resume,
            "A Host batch requires one fresh thread."
        );
        let count = match batch {
            Batch::Text | Batch::Search => 0,
            Batch::Files(approved) => {
                private_dir(&desk.root)?;
                let family = Family {
                    desk,
                    thread,
                    id: thread,
                };
                launch::validate_batch(family, &approved.0, |_| true)?;
                approved.0.grants.len()
            }
        };
        owners.insert(thread, (thread, count));
        return Ok(());
    }
    desk.join(thread, source.map(str::parse).transpose()?, resume)
}

#[derive(Clone, Copy)]
pub struct Family {
    desk: &'static Desk,
    thread: Uuid,
    id: Uuid,
}

pub fn family(thread: &str) -> Result<Family> {
    let desk = DESK.get().context("Start a Host chat first.")?;
    let thread = thread.parse()?;
    let id = desk
        .counts()
        .get(&thread)
        .context("No active Host family.")?
        .0;
    Ok(Family { desk, thread, id })
}

impl Family {
    fn table(self, doc: &Locked) -> Result<&Table> {
        ensure!(
            doc.ledger.members.get(&self.thread) == Some(&self.id),
            "Host family changed"
        );
        doc.ledger
            .tables
            .get(&self.id)
            .context("Unknown Host family")
    }

    pub fn count(self) -> Option<usize> {
        self.desk.counts().get(&self.thread).map(|&(_, n)| n)
    }

    /// Interactive releases must happen under the ledger lock. A batch
    /// has one immutable table for the lifetime of its only thread.
    fn with_table<T>(self, read: impl FnOnce(Uuid, &Table) -> T) -> Result<T> {
        match &self.desk.batch {
            None => {
                let locked = self.desk.lock()?;
                let table = self.table(&locked)?;
                Ok(read(locked.ledger.members[&self.thread], table))
            }
            Some(Batch::Files(approved)) => {
                let owner = self
                    .desk
                    .counts()
                    .get(&self.thread)
                    .context("No batch owner")?
                    .0;
                ensure!(owner == self.id, "Wrong batch owner");
                Ok(read(owner, &approved.0))
            }
            Some(Batch::Text | Batch::Search) => anyhow::bail!("No files in this batch."),
        }
    }

    pub fn handles(self) -> Result<Vec<Handle>> {
        let table = self.with_table(|_, table| table.clone())?;
        let view = launch::project(self, &table)?;
        Ok(table
            .grants
            .iter()
            .map(|(key, grant)| grant.handle(key, view.binding(key).err()))
            .chain(
                table
                    .snapshots
                    .iter()
                    .map(|(key, snapshot)| snapshot.handle(key)),
            )
            .collect())
    }
}

#[cfg(test)]
mod tests;
