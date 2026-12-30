//! Operator presence belongs to this process, never to a child environment or a chat.
use std::io;
use std::io::IsTerminal;
use std::process::Command;
use std::sync::OnceLock;

static ADMISSION: OnceLock<std::path::PathBuf> = OnceLock::new();

pub fn picker_root() -> Option<&'static std::path::Path> {
    ADMISSION.get().map(std::path::PathBuf::as_path)
}

pub fn active() -> bool {
    ADMISSION.get().is_some()
}

pub fn authorize(hint: Option<&std::path::Path>) -> io::Result<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() || !io::stderr().is_terminal() {
        return Err(io::Error::other("--host requires an interactive terminal"));
    }
    let home = std::env::home_dir().ok_or_else(|| io::Error::other("no home directory"))?;
    let helper = home.join(".local/bin/codex-sudo");
    let status = Command::new(&helper)
        .args([
            "--authenticate-host",
            "--reason",
            "Open Host with ChatGPT or OpenRouter. Use /access to share desktop files with a chat family.",
            "--",
            "/usr/bin/true",
        ])
        .status()
        .map_err(|error| io::Error::other(format!("{}: {error}", helper.display())))?;
    if !status.success() {
        return Err(io::Error::other("HOST session not authorized"));
    }
    ADMISSION
        .set(
            hint.and_then(|p| p.canonicalize().ok())
                .filter(|p| p.is_dir())
                .unwrap_or(home),
        )
        .map_err(|_| io::Error::other("HOST session already authorized"))
}
