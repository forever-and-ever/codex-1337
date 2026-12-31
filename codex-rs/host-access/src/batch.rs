//! One invocation, one thread, no persistent ledger or interactive grant channel.
use std::path::Path;
use std::process::Command;
use std::process::Stdio;

use anyhow::Context;
use anyhow::Result;
use anyhow::ensure;

use super::DESK;
use super::Desk;
use super::Grant;
use super::Table;
use super::launch;
use super::operator;

pub enum Batch {
    Text,
    Search,
    Files(Approved),
}

pub struct Approved(pub(super) Table);

impl Approved {
    pub fn writable(&self) -> bool {
        self.0.grants.values().any(|grant| grant.write)
    }
}

pub fn batch() -> Option<&'static Batch> {
    DESK.get()?.batch.as_ref()
}

impl Batch {
    /// Inspect the originals, not canonicalized destinations. The same
    /// identities are checked when attaching and before each file action.
    pub fn files(home: &Path, read: &[String], write: &[String]) -> Result<Self> {
        let table = selection(home, read, write)?;
        let helper = std::env::home_dir()
            .context("No operator home")?
            .join(".local/bin/codex-sudo");
        let status = Command::new(helper)
            .current_dir("/")
            .args([
                "--as-user",
                "--reason",
                &reason(&table)?,
                "--",
                "/usr/bin/true",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .status()?;
        ensure!(status.success(), "Host file batch not authorized.");
        Ok(Self::Files(Approved(table)))
    }

    pub fn install(self, home: &Path) -> Result<()> {
        let desk = Desk {
            batch: Some(self),
            ..Desk::new(home)
        };
        DESK.set(desk)
            .map_err(|_| anyhow::anyhow!("Host controller already active"))
    }
}

fn selection(home: &Path, read: &[String], write: &[String]) -> Result<Table> {
    ensure!(
        (1..=16).contains(&(read.len() + write.len())),
        "Choose 1–16 files or directories."
    );
    let mut entries = std::collections::BTreeMap::new();
    for (paths, writable) in [(read, false), (write, true)] {
        for entry in paths {
            let (name, path) = entry.split_once('=').context("Expected NAME=PATH")?;
            ensure!(
                operator::alias_ok(name) && operator::plain(path, 4096),
                "Use a simple alias and a plain path."
            );
            let path = std::path::absolute(operator::desktop_path(path))?;
            ensure!(
                entries.insert(name, (path, writable)).is_none(),
                "Repeated file alias: {name}"
            );
        }
    }
    let paths = entries
        .values()
        .map(|(p, _)| p.as_path())
        .collect::<Vec<_>>();
    let bindings = launch::batch_lookup(&Desk::root(home), &paths)?;
    let mut table = Table::default();
    for ((alias, (_, write)), result) in entries.into_iter().zip(bindings) {
        let binding = result.map_err(|message| anyhow::anyhow!("{alias}: {message}"))?;
        ensure!(!write || !binding.read_only, "{alias} is read-only.");
        for (name, other) in &table.grants {
            ensure!(
                !binding.covers(other.path()) && !other.binding.covers(&binding.path),
                "{alias} overlaps {name}. Choose disjoint roots."
            );
        }
        table
            .grants
            .insert(alias.to_owned(), Grant { binding, write });
    }
    Ok(table)
}

fn reason(table: &Table) -> Result<String> {
    let rows = table
        .grants
        .iter()
        .map(|(alias, grant)| {
            let mode = if grant.write { "rw" } else { "r" };
            let kind = if grant.binding.tree { "tree" } else { "file" };
            let path = grant.path();
            Ok(format!(
                "[{mode}] {kind} /files/{alias} = {}",
                serde_json::to_string(path)?
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(format!(
        "One ChatGPT job with offline commands:\n{}",
        rows.join("\n")
    ))
}
