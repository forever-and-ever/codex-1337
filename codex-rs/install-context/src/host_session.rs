//! Operator presence belongs to this process, never to a child environment or a chat.
use std::io;
use std::io::IsTerminal;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Host,
    Operator,
}

struct Admission {
    picker: PathBuf,
    operator: Option<Operator>,
}

/// Only the authenticated process can lend the desktop tools a login identity.
pub struct Operator {
    home: PathBuf,
    profile: PathBuf,
}

impl Operator {
    pub fn home(&self) -> &Path {
        &self.home
    }

    pub fn profile(&self) -> &Path {
        &self.profile
    }
}

static ADMISSION: OnceLock<Admission> = OnceLock::new();

pub fn operator() -> Option<&'static Operator> {
    ADMISSION.get()?.operator.as_ref()
}

pub fn picker_root() -> Option<&'static Path> {
    ADMISSION.get().map(|session| session.picker.as_path())
}

pub fn active() -> bool {
    ADMISSION.get().is_some()
}

pub fn authorize(mode: Mode, hint: Option<&Path>) -> io::Result<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() || !io::stderr().is_terminal() {
        return Err(io::Error::other(
            "Desktop access requires an interactive terminal",
        ));
    }
    let home = std::env::home_dir().ok_or_else(|| io::Error::other("no home directory"))?;
    let profile = home.join(".local/state/codex-lands/operator");
    let reason = match mode {
        Mode::Host => {
            "Open Host with ChatGPT or OpenRouter. Use /access to share desktop files with a chat family."
        }
        Mode::Operator => {
            if std::env::var_os("CODEX_HOME").as_deref() != Some(profile.as_os_str())
                || profile.canonicalize()? != profile
                || !profile.is_dir()
            {
                return Err(io::Error::other("Open Operator from the desktop launcher."));
            }
            "OPERATOR: let ChatGPT or OpenRouter run commands as you, outside /access, with your files, network and devices. Each sudo request needs a separate password."
        }
    };
    let helper = home.join(".local/bin/codex-sudo");
    let status = Command::new(&helper)
        .args([
            "--authenticate-host",
            "--reason",
            reason,
            "--",
            "/usr/bin/true",
        ])
        .status()
        .map_err(|error| io::Error::other(format!("{}: {error}", helper.display())))?;
    if !status.success() {
        return Err(io::Error::other("Desktop session not authorized"));
    }
    ADMISSION
        .set(Admission {
            picker: hint
                .and_then(|p| p.canonicalize().ok())
                .filter(|p| p.is_dir())
                .unwrap_or_else(|| home.clone()),
            operator: (mode == Mode::Operator).then_some(Operator { home, profile }),
        })
        .map_err(|_| io::Error::other("Desktop session already authorized"))
}
