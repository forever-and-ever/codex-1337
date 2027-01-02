//! A snapshot is data, never an administrator descriptor. The controller
//! keeps it for one window; only the isolated builder sees working copies.
use std::collections::BTreeMap;
use std::io::Read as _;
use std::io::Write as _;
use std::path::Path;
use std::process::Child;
use std::process::Command;
use std::process::Stdio;

use anyhow::Context;
use anyhow::Result;
use anyhow::ensure;
use serde::Deserialize;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::json;

use crate::Desk;
use crate::Handle;
use crate::destination;

const HELPER: &str = concat!(include_str!("objects.py"), include_str!("admin.py"));
const UNCERTAIN: &str = "Installation interrupted. Check all targets before retrying.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Access {
    #[serde(rename = "ls")]
    List,
    #[serde(rename = "r")]
    Read,
    #[default]
    #[serde(rename = "rw")]
    Edit,
    #[serde(rename = "create")]
    Create,
}

impl Access {
    pub fn label(self) -> &'static str {
        match self {
            Self::List => "[ls]",
            Self::Read => "[r]",
            Self::Edit => "[rw]",
            Self::Create => "[new]",
        }
    }

    pub(super) fn badge(self, admin: bool) -> String {
        if admin {
            format!("{} root", self.label())
        } else {
            self.label().into()
        }
    }

    pub(crate) fn file(write: bool) -> Self {
        if write { Self::Edit } else { Self::Read }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Entry {
    name: String,
    kind: String,
}

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct Image {
    pub version: String,
    pub text: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub enum CreationMode {
    #[default]
    #[serde(rename = "0600")]
    Private,
    #[serde(rename = "0644")]
    Readable,
}

impl CreationMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Private => "0600",
            Self::Readable => "0644",
        }
    }

    pub fn toggle(&mut self) {
        *self = match self {
            Self::Private => Self::Readable,
            Self::Readable => Self::Private,
        };
    }
}

#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub(crate) enum Original {
    Existing { before: Image },
    Absent { parent: String, mode: CreationMode },
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Snapshot {
    Listing { admin: bool, entries: Vec<Entry> },
    Read(Image),
    Edit { original: Original, text: String },
}

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(tag = "snapshot", rename_all = "snake_case")]
pub(super) enum Description {
    Listing { entries: Vec<Entry> },
    RootListing { entries: Vec<Entry> },
    RootRead,
    RootEdit,
    RootCreate,
}

pub(crate) type Snapshots = BTreeMap<String, Snapshot>;

impl Snapshot {
    pub fn access(&self) -> Access {
        match self {
            Self::Listing { .. } => Access::List,
            Self::Read(_) => Access::Read,
            Self::Edit {
                original: Original::Absent { .. },
                ..
            } => Access::Create,
            Self::Edit { .. } => Access::Edit,
        }
    }

    pub fn admin(&self) -> bool {
        !matches!(self, Self::Listing { admin: false, .. })
    }

    pub fn handle(&self, key: &str) -> Handle {
        Handle {
            path: destination(key),
            tree: false,
            write: matches!(self, Self::Edit { .. }),
            details: Some(crate::Details::Snapshot(match self {
                Self::Listing {
                    admin: false,
                    entries,
                } => Description::Listing {
                    entries: entries.clone(),
                },
                Self::Listing {
                    admin: true,
                    entries,
                } => Description::RootListing {
                    entries: entries.clone(),
                },
                Self::Read(_) => Description::RootRead,
                Self::Edit {
                    original: Original::Absent { .. },
                    ..
                } => Description::RootCreate,
                Self::Edit { .. } => Description::RootEdit,
            })),
        }
    }

    pub fn change(&self) -> Option<Change<'_>> {
        match self {
            Self::Edit {
                original: Original::Existing { before },
                text,
            } if before.text == *text => None,
            Self::Edit { original, text } => Some(Change {
                original,
                after: text,
            }),
            _ => None,
        }
    }
}

#[derive(Serialize)]
pub(crate) struct Change<'a> {
    #[serde(flatten)]
    pub original: &'a Original,
    pub after: &'a str,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Capture {
    Listing { entries: Vec<Entry> },
    File(Image),
    Absent { parent: String },
    Failed { error: String },
}

fn problem(error: &str) -> &'static str {
    match error {
        "missing" => "Not found.",
        "changed" => "Selection changed.",
        "exists" => "Already exists. Request [rw] to edit.",
        "not_directory" => "A path component is not a directory.",
        "symlink" => "Symlink in path. Choose the real location.",
        "unreadable" => "Permission denied.",
        "controller" => "Active Host profile.",
        "size" => "Limit: 64 KiB of text or 2,048 names totalling 64 KiB.",
        _ => "Select a directory for [ls] or one regular UTF-8 file for root access.",
    }
}

pub(crate) type Captures = BTreeMap<String, Result<Snapshot, &'static str>>;

pub(crate) fn capture(
    desk: &Desk,
    paths: &BTreeMap<String, (Access, Option<&str>)>,
    admin: bool,
) -> Result<Captures> {
    if paths.is_empty() {
        return Ok(BTreeMap::new());
    }
    ensure!(
        admin || paths.values().all(|(mode, _)| *mode == Access::List),
        "Expected directory listings."
    );
    let job = if admin {
        let targets = paths
            .iter()
            .map(|(p, (access, _))| format!("{} {p}", access.label()))
            .collect::<Vec<_>>();
        Helper::open(
            desk,
            Operation::Capture(&format!(
                "Share snapshots with this chat family:\n{}",
                targets.join("\n")
            )),
        )?
    } else {
        Helper::open(desk, Operation::List)?
    };
    let mut result: BTreeMap<String, Capture> = job
        .send(&json!({"profile":desk.root.parent(),"targets":paths}))
        .context("Could not read the selected snapshots.")?;
    ensure!(result.keys().eq(paths.keys()), "Incomplete snapshot.");
    paths
        .iter()
        .map(|(path, (mode, _))| {
            let item = match (mode, result.remove(path)) {
                (Access::List, Some(Capture::Listing { entries })) => {
                    Ok(Snapshot::Listing { admin, entries })
                }
                (Access::Read, Some(Capture::File(image))) => Ok(Snapshot::Read(image)),
                (Access::Edit, Some(Capture::File(before))) => Ok(Snapshot::Edit {
                    text: before.text.clone(),
                    original: Original::Existing { before },
                }),
                (Access::Create, Some(Capture::Absent { parent })) => Ok(Snapshot::Edit {
                    original: Original::Absent {
                        parent,
                        mode: CreationMode::default(),
                    },
                    text: String::new(),
                }),
                (_, Some(Capture::Failed { error })) => Err(problem(&error)),
                _ => anyhow::bail!("Unexpected snapshot."),
            };
            Ok((path.clone(), item))
        })
        .collect()
}

// Select the helper's operation before authentication. The subsequent
// data frame cannot turn a listing or snapshot into an installation.
#[derive(Clone, Copy)]
enum Operation<'a> {
    List,
    Capture(&'a str),
    Install(&'a str),
}

/// The fixed, isolated interpreter starts with an empty input pipe. No
/// filenames, original bytes or edits appear in sudo's command line.
pub(super) struct Helper {
    process: Option<Child>,
    attended: bool,
}

#[cfg(not(test))]
fn authenticate(display: &str, receipt: &Path) -> Result<Command> {
    let home = std::env::home_dir().context("No operator home")?;
    let askpass = home
        .join(".local/bin/codex-sudo")
        .canonicalize()?
        .with_file_name("codex-sudo-askpass");
    ensure!(askpass.is_file(), "Install the Host password helper.");
    let mut sudo = Command::new("/usr/bin/sudo");
    sudo.env_clear();
    for name in [
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "XAUTHORITY",
        "XDG_RUNTIME_DIR",
        "DBUS_SESSION_BUS_ADDRESS",
        "HOME",
    ] {
        if let Some(value) = std::env::var_os(name) {
            sudo.env(name, value);
        }
    }
    sudo.env("SUDO_ASKPASS", askpass)
        .env("CODEX_SUDO_TARGET_UID", "0")
        .env("CODEX_SUDO_ATTENDANCE", receipt)
        .env("CODEX_SUDO_REASON", display)
        .env("CODEX_SUDO_COMMAND", "Codex · reviewed file operation")
        .args(["-kA", "--", "/usr/bin/python3"]);
    Ok(sudo)
}

impl Helper {
    fn open(desk: &Desk, op: Operation<'_>) -> Result<Self> {
        let (operation, approval) = match op {
            Operation::List => ("list", None),
            Operation::Capture(display) => ("capture", Some(display)),
            Operation::Install(display) => ("install", Some(display)),
        };
        ensure!(desk.batch.is_none(), "No interactive access in batch.");
        let dir = tempfile::TempDir::new_in(&desk.root)?;
        let receipt = dir.path().join("present");
        let mut command = if let Some(display) = approval {
            authenticate(display, &receipt)?
        } else {
            let mut python = Command::new("/usr/bin/python3");
            python.env_clear();
            python
        };
        let child = command
            .args(["-ISB", "-c", HELPER])
            .arg(operation)
            .current_dir("/")
            .env("PATH", "/usr/bin")
            .env("LANG", "C.UTF-8")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut worker = Self {
            process: Some(child),
            attended: false,
        };
        let mut banner = [0; 6];
        let ready = worker
            .process
            .as_mut()
            .and_then(|p| p.stdout.as_mut())
            .is_some_and(|out| out.read_exact(&mut banner).is_ok() && &banner == b"ready\n");
        worker.attended = approval.is_some() && receipt.is_file();
        ensure!(
            ready && (approval.is_none() || worker.attended),
            "Not authenticated. Check the desktop password dialog."
        );
        Ok(worker)
    }

    fn send<T: DeserializeOwned>(mut self, packet: &serde_json::Value) -> Result<T> {
        let mut proc = self.process.take().context("File helper closed")?;
        let mut input = proc.stdin.take().context("Missing helper input")?;
        let sent = input
            .write_all(&serde_json::to_vec(packet)?)
            .and_then(|()| input.write_all(b"\n"));
        drop(input);
        let result = proc.wait_with_output()?;
        sent?;
        ensure!(result.status.success(), "File helper stopped.");
        Ok(serde_json::from_slice(&result.stdout)?)
    }

    pub fn for_install(desk: &Desk, changes: &BTreeMap<&str, Change<'_>>) -> Result<Self> {
        ensure!(!changes.is_empty(), "No changes to install.");
        let names = changes
            .iter()
            .map(|(path, change)| match change.original {
                Original::Existing { .. } => format!("Edit {path}"),
                Original::Absent { mode, .. } => {
                    format!("Create {path} · root:root {}", mode.label())
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        Self::open(
            desk,
            Operation::Install(&format!("Install the reviewed changes as root:\n{names}")),
        )
    }

    pub fn install(
        self,
        profile: &Path,
        request: Option<u128>,
        pending: Option<u128>,
        shown: u64,
        current: u64,
        changes: &BTreeMap<&str, Change<'_>>,
    ) -> Result<BTreeMap<String, String>> {
        let edits = crate::law::install(
            changes.len(),
            request,
            pending,
            self.attended,
            shown,
            current,
            changes,
        )
        .context("Review changed. Reopen /access.")?;
        let result: Installation = self
            .send(&json!({"profile":profile,"targets":edits}))
            .map_err(|_| anyhow::anyhow!(UNCERTAIN))?;
        match result {
            Installation::Done { updated }
                if updated.keys().map(String::as_str).eq(edits.keys().copied()) =>
            {
                Ok(updated)
            }
            Installation::Failed { error } if error == "stale" => anyhow::bail!(
                "Not installed. An original changed or is unavailable. Request fresh copies."
            ),
            _ => anyhow::bail!(UNCERTAIN),
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Installation {
    Done { updated: BTreeMap<String, String> },
    Failed { error: String },
}

impl Drop for Helper {
    fn drop(&mut self) {
        if let Some(mut child) = self.process.take() {
            drop(child.stdin.take());
            let _ = child.wait();
        }
    }
}

// A disposable user namespace maps the fixture owner to 0:0 without any
// host privilege. Only the test build substitutes the password ceremony.
#[cfg(test)]
fn authenticate(_: &str, receipt: &Path) -> Result<Command> {
    std::fs::write(receipt, "")?;
    let mut fixture = Command::new("/usr/bin/unshare");
    fixture
        .env_clear()
        .args(["--map-root-user", "--", "/usr/bin/python3"]);
    Ok(fixture)
}
