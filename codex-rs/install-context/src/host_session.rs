//! Operator presence belongs to this process, never to a child environment or a chat.
use std::io;
use std::io::IsTerminal;
use std::process::Command;
use std::sync::OnceLock;

static ADMISSION: OnceLock<()> = OnceLock::new();

pub fn active() -> bool {
    ADMISSION.get().is_some()
}

pub fn authorize() -> io::Result<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() || !io::stderr().is_terminal() {
        return Err(io::Error::other("--host requires an interactive terminal"));
    }
    let home = std::env::home_dir().ok_or_else(|| io::Error::other("no home directory"))?;
    let helper = home.join(".local/bin/codex-sudo");
    let status = Command::new(&helper)
        .args([
            "--authenticate-host",
            "--reason",
            "Allow this window to act as you on the desktop and use enrolled ChatGPT or OpenRouter models until it exits.",
            "--",
            "/usr/bin/true",
        ])
        .status()
        .map_err(|error| io::Error::other(format!("{}: {error}", helper.display())))?;
    if !status.success() {
        return Err(io::Error::other("HOST session not authorized"));
    }
    ADMISSION
        .set(())
        .map_err(|()| io::Error::other("HOST session already authorized"))
}
