use std::collections::VecDeque;
use std::fmt::Write;
use std::io;
use std::path::Path;
use std::path::PathBuf;
use std::process::ExitStatus;

#[derive(Debug, thiserror::Error)]
pub(super) enum Failure {
    #[error("Did not become ready before the reload deadline")]
    StartupTimedOut,
    #[error("Launch did not finish before the reload deadline")]
    LaunchTimedOut,
    #[error("Exited before becoming ready ({0})")]
    Exited(ExitStatus),
    #[error("Could not prepare the UI terminal: {0}")]
    Resize(io::Error),
    #[error("Could not start the UI: {0}")]
    Start(io::Error),
    #[error("Reload protocol check failed: {0}")]
    Protocol(io::Error),
    #[error("Draft compatibility check failed: {0}")]
    Checkpoint(io::Error),
    #[error("No UI worker slot available; earlier workers or launches are still active")]
    NoWorkerSlot,
}

#[derive(Default)]
pub(super) struct RecoveryReport {
    executable: PathBuf,
    failures: VecDeque<(PathBuf, Failure)>,
}

impl RecoveryReport {
    pub(super) fn trying(&mut self, executable: &Path) {
        executable.clone_into(&mut self.executable);
    }

    pub(super) fn record(&mut self, failure: Failure) {
        if self.failures.len() == 2 {
            self.failures.pop_front();
        }
        self.failures
            .push_back((std::mem::take(&mut self.executable), failure));
    }

    pub(super) fn lines(&self) -> String {
        let mut report = String::new();
        for (executable, failure) in &self.failures {
            let executable = terminal_text(&executable.to_string_lossy(), /*limit*/ 160);
            let failure = terminal_text(&failure.to_string(), /*limit*/ 240);
            let _ = write!(report, "\r\n{failure}\r\n  UI: {executable}\r\n");
        }
        report
    }
}

fn terminal_text(text: &str, limit: usize) -> String {
    let mut chars = text.chars().flat_map(char::escape_debug);
    let mut line = chars.by_ref().take(limit).collect::<String>();
    if chars.next().is_some() {
        line.push('…');
    }
    line
}
