//! The embedded Host has one operator and one execution boundary. Neither
//! ordinary land RPC nor a serialized prompt can carry the operator channel.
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
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::OnceLock;

use anyhow::Context;
use anyhow::Result;
use anyhow::ensure;
pub use launch::Action;
pub use launch::Outcome;
pub use launch::Read;
pub use launch::Save;
pub use launch::Shell;
pub use operator::Decision;
pub use operator::Draft;
pub use operator::Request;
pub use operator::Row;
pub use operator::Suggestion;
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
    grants: BTreeMap<String, Grant>,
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

/// Public projection. No source names, paths, cuts or filesystem errors.
#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct Handle {
    pub path: String,
    pub tree: bool,
    pub write: bool,
}

impl Table {
    fn handles(&self) -> Vec<Handle> {
        self.grants
            .iter()
            .map(|(alias, grant)| grant.handle(alias))
            .collect()
    }
}

impl Grant {
    fn handle(&self, alias: &str) -> Handle {
        Handle {
            path: format!("/files/{alias}"),
            tree: self.tree(),
            write: self.write,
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
    fn new(home: &Path) -> Self {
        Self {
            root: home.join("host-files-v1"),
            pending: Mutex::default(),
            jobs: Mutex::default(),
            counts: Mutex::default(),
        }
    }

    fn lock(&self) -> Result<Locked> {
        private_dir(&self.root)?;
        let lock = File::options()
            .mode(0o600)
            .create(true)
            .append(true)
            .open(self.root.join("lock"))?;
        lock.lock()?;
        let ledger = match File::open(self.root.join("families.json")) {
            Ok(file) => serde_json::from_reader(file)?,
            Err(e) if e.kind() == ErrorKind::NotFound => Ledger::default(),
            Err(e) => return Err(e.into()),
        };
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
        self.counts().insert(thread, (family, table.grants.len()));
        Ok(())
    }
}

/// A process with a Host ledger must never issue ordinary desktop tools,
/// including while a second thread is being initialized.
pub fn governed() -> bool {
    DESK.get().is_some()
}

pub fn attach(home: &Path, thread: &str, source: Option<&str>, resume: bool) -> Result<()> {
    let desk = DESK.get_or_init(|| Desk::new(home));
    ensure!(
        desk.root == home.join("host-files-v1"),
        "Host profile changed"
    );
    desk.join(thread.parse()?, source.map(str::parse).transpose()?, resume)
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

    pub fn handles(self) -> Result<Vec<Handle>> {
        Ok(self.table(&self.desk.lock()?)?.handles())
    }
}

#[cfg(test)]
mod tests;
