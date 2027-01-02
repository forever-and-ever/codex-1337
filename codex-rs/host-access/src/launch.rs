//! Trusted controller → private mount builder → sealed command. An EOF is not consent.
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::process::Stdio;
use std::sync::Arc;

use anyhow::Context;
use anyhow::Result;
use anyhow::ensure;
use serde::Serialize;
use tempfile::TempDir;
use tokio::io::AsyncBufReadExt;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tokio::io::BufReader;

use crate::Binding;
use crate::Family;
use crate::Snapshot;
use crate::Table;
use crate::law;
use crate::private_dir;

const BUILDER: &str = concat!(include_str!("objects.py"), include_str!("view.py"));
const OUTPUT_LIMIT: usize = 64 * 1024;

fn builder(mode: &str) -> Command {
    let mut command = Command::new("/usr/bin/python3");
    command
        .args(["-ISB", "-c", BUILDER, mode])
        .current_dir("/")
        .env_clear()
        .env("PATH", "/usr/bin")
        .env("LANG", "C.UTF-8")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    command
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Scope {
    Interactive {
        profile: PathBuf,
    },
    Batch {
        protected: Vec<PathBuf>,
        startup: Vec<PathBuf>,
    },
}

impl Scope {
    fn interactive(root: &Path) -> Result<Self> {
        Ok(Self::Interactive {
            profile: root.parent().context("No Host profile")?.to_owned(),
        })
    }

    fn batch(root: &Path) -> Result<Self> {
        Ok(Self::Batch {
            protected: batch_protected(root)?,
            startup: batch_startup_paths()?,
        })
    }
}

fn batch_protected(root: &Path) -> Result<Vec<PathBuf>> {
    let home = std::env::home_dir()
        .context("No operator home")?
        .canonicalize()?;
    let mut paths = [
        "/dev",
        "/proc",
        "/run",
        "/sys",
        "/usr",
        "/boot",
        "/opt",
        "/etc/codex-lands-production",
        "/etc/codex-lands",
        "/var/lib/codex-lands",
        "/etc/shadow",
        "/etc/gshadow",
        "/etc/sudoers",
        "/etc/sudoers.d",
    ]
    .map(PathBuf::from)
    .to_vec();
    paths.extend(
        [
            ".codex",
            ".local",
            ".ssh",
            ".gnupg",
            ".aws",
            ".config/codex-lands",
            ".config/gh",
            ".config/codex",
            ".pki",
            "security",
            "bin",
        ]
        .map(|path| home.join(path)),
    );
    paths.push(root.parent().context("No Host profile")?.to_owned());
    Ok(paths)
}

fn batch_startup_paths() -> Result<Vec<PathBuf>> {
    let home = std::env::home_dir()
        .context("No operator home")?
        .canonicalize()?;
    let mut paths = [
        ".config/systemd",
        ".config/autostart",
        ".profile",
        ".bashrc",
        ".bash_profile",
        ".zshenv",
        ".zshrc",
        ".xinitrc",
        ".xprofile",
        ".gitconfig",
        ".config/git",
        ".config/fish",
        ".config/alacritty",
        ".config/i3",
    ]
    .map(|name| home.join(name))
    .to_vec();
    paths.push(PathBuf::from("/etc/systemd"));
    Ok(paths)
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum Inspection {
    Found(Binding),
    Unavailable(LookupFailure),
}

// Only these path-free diagnostics may leave the controller on approval.
#[derive(Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum LookupFailure {
    InvalidPath,
    Missing,
    NotDirectory,
    Symlink,
    Controller,
    Unreadable,
    Protected,
    Unbindable,
}

impl LookupFailure {
    pub(super) fn message(self) -> &'static str {
        match self {
            Self::InvalidPath => "Enter an absolute path without '..'.",
            Self::Missing => "Not found.",
            Self::NotDirectory => "A path component is not a directory.",
            Self::Symlink => "Symlink in path. Choose the real location.",
            Self::Controller => "Active Host profile. Select a different location.",
            Self::Unreadable => "Your account cannot read this path.",
            Self::Protected => "Unavailable or protected.",
            Self::Unbindable => "Cannot bind this object. Choose a regular file or folder.",
        }
    }
}

fn probe(paths: &[&Path], scope: &Scope) -> Result<Vec<Result<Binding, LookupFailure>>> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let bytes = serde_json::to_vec(&(paths, scope))?;
    let mut proc = builder("inspect").spawn()?;
    let written = proc
        .stdin
        .take()
        .context("Missing inspector input")?
        .write_all(&bytes);
    let captured = proc.wait_with_output()?;
    written?;
    ensure!(captured.status.success(), "Cannot inspect these paths.");
    let bindings: Vec<Inspection> = serde_json::from_slice(&captured.stdout)?;
    ensure!(bindings.len() == paths.len(), "Incomplete file inspection");
    bindings
        .into_iter()
        .zip(paths)
        .map(|(item, path)| match item {
            Inspection::Found(binding) => {
                ensure!(binding.path == *path, "Unexpected file binding");
                Ok(Ok(binding))
            }
            Inspection::Unavailable(error) => Ok(Err(error)),
        })
        .collect()
}

pub(super) fn lookup(root: &Path, paths: &[&Path]) -> Result<Vec<Result<Binding, LookupFailure>>> {
    probe(paths, &Scope::interactive(root)?)
}

pub(super) fn batch_lookup(
    root: &Path,
    paths: &[&Path],
) -> Result<Vec<Result<Binding, &'static str>>> {
    Ok(probe(paths, &Scope::batch(root)?)?
        .into_iter()
        .map(|b| b.map_err(LookupFailure::message))
        .collect())
}

fn snapshot(paths: &[&Path], scope: &Scope) -> Result<Vec<Binding>> {
    probe(paths, scope)?
        .into_iter()
        .map(|b| b.map_err(|e| anyhow::Error::msg(e.message())))
        .collect()
}

/// Validate the actual candidate view before publishing. EOF after the
/// builder's ready signal tears it down without sending any user payload.
pub(super) fn validate_batch(
    family: Family,
    table: &Table,
    selected: impl Fn(&str) -> bool,
) -> Result<()> {
    let stage = TempDir::new_in(&family.desk.root)?;
    let plan = prepare(family, table, &stage)?;
    for entry in &plan.entries {
        ensure!(
            !selected(entry.key) || entry.binding == table.grants[entry.key].binding,
            "Selection changed. Choose {} again.",
            entry.binding.path.display()
        );
    }
    let mut proc = builder("prepare").spawn()?;
    let mut input = proc.stdin.take().context("Missing builder input")?;
    serde_json::to_writer(&mut input, &plan)?;
    input.write_all(b"\n")?;
    drop(input);
    let check = proc.wait_with_output()?;
    ensure!(
        check.status.success() && check.stdout == b"ready\n",
        "Cannot mount this selection. Check /access for missing files or changed mounts."
    );
    ensure!(
        capture(table, &plan.scope)?
            .iter()
            .eq(plan.entries.iter().map(|entry| &entry.binding)),
        "Files changed during approval. Choose the affected path again."
    );
    Ok(())
}

pub(super) fn inspect(root: &Path, path: &Path) -> Result<Binding> {
    snapshot(&[path], &Scope::interactive(root)?)?
        .pop()
        .context("No selected file")
}

#[derive(Serialize)]
struct Entry<'a> {
    key: &'a str,
    target: String,
    binding: Binding,
    cuts: Vec<PathBuf>,
    write: bool,
}

#[derive(Serialize)]
struct Plan<'a> {
    entries: Vec<Entry<'a>>,
    copies: BTreeMap<&'a str, CopyView<'a>>,
    scope: Scope,
    stage: &'a Path,
    scratch: PathBuf,
    instructions: Option<&'a Path>,
}

#[derive(Serialize)]
struct CopyView<'a> {
    text: &'a str,
    write: bool,
}

#[derive(serde::Deserialize)]
struct Finished {
    output: String,
    truncated: bool,
    edits: BTreeMap<String, String>,
}

fn capture(table: &Table, scope: &Scope) -> Result<Vec<Binding>> {
    snapshot(
        &table
            .grants
            .values()
            .map(crate::Grant::path)
            .collect::<Vec<_>>(),
        scope,
    )
}

fn exclusions(saved: &Binding, live: &Binding) -> Vec<PathBuf> {
    let mut cuts = Vec::<PathBuf>::new();
    // Component ordering puts every ancestor before its descendants.
    let names: BTreeSet<_> = saved.cuts.iter().chain(&live.cuts).collect();
    for name in names {
        if law::cut(
            saved.cuts.contains(name),
            live.cuts.contains(name),
            cuts.last().is_some_and(|prior| name.starts_with(prior)),
        ) {
            cuts.push(name.clone());
        }
    }
    cuts
}

pub(super) fn current_cuts(family: Family, binding: &Binding) -> Result<Vec<PathBuf>> {
    let live = inspect(&family.desk.root, &binding.path)?;
    ensure!(
        live.identity == binding.identity,
        "Object changed; select it again."
    );
    Ok(exclusions(binding, &live))
}

fn prepare<'a>(family: Family, table: &'a Table, stage: &'a TempDir) -> Result<Plan<'a>> {
    let root = &family.desk.root;
    let scope = if family.desk.batch.is_some() {
        Scope::batch(root)?
    } else {
        Scope::interactive(root)?
    };
    let live = capture(table, &scope)?;
    let mut entries = Vec::new();
    for ((key, grant), binding) in table.grants.iter().zip(live) {
        let saved = &grant.binding;
        let write = law::writable(
            grant.write,
            binding.identity == saved.identity && binding.tree == saved.tree,
            binding.read_only,
        )
        .context("A Host root changed. Reopen /access.")?;
        let cuts = exclusions(saved, &binding);
        entries.push(Entry {
            key,
            target: crate::destination(key),
            binding,
            cuts,
            write,
        });
    }
    let scratch = root.join("scratch").join(family.id.to_string());
    private_dir(&scratch)?;
    let copies = table
        .snapshots
        .iter()
        .filter_map(|(path, item)| {
            let copy = match item {
                Snapshot::Listing { .. } => return None,
                Snapshot::Read(original) => CopyView {
                    text: &original.text,
                    write: false,
                },
                Snapshot::Edit { text, .. } => CopyView { text, write: true },
            };
            Some((path.as_str(), copy))
        })
        .collect();
    Ok(Plan {
        entries,
        copies,
        scope,
        stage: stage.path(),
        scratch,
        instructions: family
            .desk
            .instructions
            .as_deref()
            .filter(|path| path.is_dir()),
    })
}

#[derive(Debug, Serialize)]
pub struct Outcome {
    pub output: String,
    pub exit_code: Option<i32>,
    pub truncated: bool,
}

#[derive(serde::Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Shell {
    pub command: String,
}

#[derive(serde::Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Read {
    pub path: String,
}

#[derive(serde::Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Save {
    pub path: String,
    pub text: String,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case", tag = "action")]
pub enum Action {
    Exec(Shell),
    Read(Read),
    Save(Save),
}

/// Path-free failures safe to report without exposing the controller's errors.
#[derive(Debug)]
pub enum CopyFailure {
    Invalid,
    Conflict,
}

impl std::fmt::Display for CopyFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Invalid => "Working copies not saved. Keep files readable and within 64 KiB of UTF-8 text without NUL.",
            Self::Conflict => "Could not publish edits. Check list_access and read the working copies again.",
        })
    }
}

impl Family {
    #[cfg(test)]
    pub(super) async fn execute(self, command: String) -> Result<Outcome> {
        self.run(Action::Exec(Shell { command })).await
    }

    fn jobs(
        self,
    ) -> std::sync::MutexGuard<'static, BTreeMap<uuid::Uuid, tokio::sync::broadcast::Sender<()>>>
    {
        self.desk
            .jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn running(self) -> usize {
        self.jobs()
            .get(&self.id)
            .map_or(0, tokio::sync::broadcast::Sender::receiver_count)
    }

    pub fn stop(self) {
        if let Some(sender) = self.jobs().get(&self.id) {
            let _ = sender.send(());
        }
    }

    /// The controller has no input stream to a previously released job.
    pub async fn run(self, action: Action) -> Result<Outcome> {
        let mut stop = {
            let mut jobs = self.jobs();
            jobs.retain(|_, tx| tx.receiver_count() != 0);
            jobs.entry(self.id)
                .or_insert_with(|| tokio::sync::broadcast::channel(1).0)
                .subscribe()
        };
        tokio::select! {
            biased;
            _ = stop.recv() => anyhow::bail!("Stopped by operator"),
            outcome = self.dispatch(action) => outcome,
        }
    }

    fn save_edits(self, revision: u64, edits: BTreeMap<String, String>) -> Result<()> {
        let mut doc = self.desk.lock()?;
        let mut table = self.table(&doc)?.clone();
        let edits = law::release(
            self.id.as_u128(),
            doc.ledger.members[&self.thread].as_u128(),
            revision,
            table.revision,
            edits,
        )
        .context("Working copies changed. Read them again.")?;
        for (name, edited) in edits {
            ensure!(
                edited.len() <= 65536 && !edited.contains('\0'),
                "Invalid working copy"
            );
            let Some(Snapshot::Edit { text, .. }) =
                Arc::make_mut(&mut table.snapshots).get_mut(&name)
            else {
                anyhow::bail!("No approved working copy");
            };
            *text = edited;
        }
        table.revision = revision.checked_add(1).context("Revision exhausted")?;
        doc.ledger.tables.insert(self.id, table);
        self.desk.publish(&doc)
    }

    async fn dispatch(self, action: Action) -> Result<Outcome> {
        let body = serde_json::to_vec(&action)?;
        ensure!(body.len() <= 96 * 1024, "Action exceeds 96 KiB");
        let table = self.with_table(|_, table| table.clone())?;
        let stage = TempDir::new_in(&self.desk.root)?;
        let (_stage, table, mut packet, bindings, scope) =
            tokio::task::spawn_blocking(move || -> Result<_> {
                let plan = prepare(self, &table, &stage)?;
                let packet = serde_json::to_vec(&plan)?;
                let bindings = plan
                    .entries
                    .into_iter()
                    .map(|e| e.binding)
                    .collect::<Vec<_>>();
                let scope = plan.scope;
                Ok((stage, table, packet, bindings, scope))
            })
            .await??;
        let mut proc = tokio::process::Command::from(builder("prepare"))
            .kill_on_drop(true)
            .spawn()?;
        let mut stdin = proc.stdin.take().context("Missing Host input")?;
        let mut stdout = BufReader::new(proc.stdout.take().context("Missing Host output")?);
        // Wait until the new view has been independently checked.
        packet.push(b'\n');
        stdin.write_all(&packet).await?;
        let mut ready = String::new();
        stdout.read_line(&mut ready).await?;
        ensure!(ready == "ready\n", "Could not verify Host file view.");
        // The isolated builder has finished. Recheck the original objects in
        // the operator namespace; the new mount namespace has different IDs.
        // Hold the mountpoint until the builder collects any private edits.
        let revision = table.revision;
        let has_copies = table
            .snapshots
            .values()
            .any(|s| !matches!(s, Snapshot::Listing { .. }));
        let latest = tokio::task::spawn_blocking(move || capture(&table, &scope)).await??;
        ensure!(latest == bindings, "Host mounts changed during preparation");
        let payload = self
            .with_table(|owner, current| {
                law::release(
                    self.id.as_u128(),
                    owner.as_u128(),
                    revision,
                    current.revision,
                    action,
                )
            })?
            .context("Host access changed during preparation")?;
        let mut commit = serde_json::to_vec(&payload)?;
        commit.push(b'\n');
        stdin.write_all(&commit).await?;
        drop(stdin);
        if has_copies {
            let mut wire = Vec::new();
            stdout.read_to_end(&mut wire).await?;
            let status = proc.wait().await?;
            let finished: Finished = serde_json::from_slice(&wire).context(CopyFailure::Invalid)?;
            if !finished.edits.is_empty() {
                tokio::task::spawn_blocking(move || self.save_edits(revision, finished.edits))
                    .await?
                    .context(CopyFailure::Conflict)?;
            }
            return Ok(Outcome {
                output: finished.output,
                exit_code: status.code(),
                truncated: finished.truncated,
            });
        }
        let mut out = Vec::new();
        let mut buf = [0_u8; 8192];
        let mut truncated = false;
        loop {
            let n = stdout.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            let keep = n.min(OUTPUT_LIMIT - out.len());
            truncated |= keep < n;
            out.extend_from_slice(&buf[..keep]);
        }
        let status = proc.wait().await?;
        Ok(Outcome {
            output: String::from_utf8_lossy(&out).into_owned(),
            exit_code: status.code(),
            truncated,
        })
    }
}
