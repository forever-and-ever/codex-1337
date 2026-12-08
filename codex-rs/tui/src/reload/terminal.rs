//! The host, not a renderer's destructors, owns the real terminal's mode lease.

use std::fs::OpenOptions;
use std::io;
use std::io::IsTerminal;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::fd::OwnedFd;
use std::os::unix::fs::OpenOptionsExt;
use tokio::io::unix::AsyncFd;

// A worker may die inside synchronized output or while owning either screen's
// input modes. End that lease before painting recovery or yielding to the shell.
pub(super) const RESET_TERMINAL: &[u8] = b"\x1b[?2026l\x1b[?1003l\x1b[?1002l\x1b[?1000l\x1b[?1006l\x1b[=0u\x1b[>4;0m\x1b[?1049l\x1b[=0u\x1b[?2004l\x1b[?1004l\x1b[?1007l\x1b[0m\x1b[?25h";

pub(super) struct RealTerminal {
    input: AsyncFd<OwnedFd>,
    output: AsyncFd<OwnedFd>,
    owns_modes: bool,
}

pub(super) enum SuspendOutcome {
    Resumed,
    Detached,
    NotForeground,
}

impl RealTerminal {
    pub(super) fn input(&self) -> &AsyncFd<OwnedFd> {
        &self.input
    }

    pub(super) fn output(&self) -> &AsyncFd<OwnedFd> {
        &self.output
    }

    pub(super) fn suspend(&mut self) -> io::Result<SuspendOutcome> {
        let input = self.input.get_ref();
        if rustix::termios::tcgetpgrp(input) != Ok(rustix::process::getpgrp()) {
            return Ok(SuspendOutcome::NotForeground);
        }
        crossterm::terminal::disable_raw_mode()?;
        io::stdout().write_all(RESET_TERMINAL)?;
        io::stdout().flush()?;
        self.owns_modes = false;
        if !crate::tui::stop_job_and_wait_for_foreground(input.as_raw_fd())? {
            return Ok(SuspendOutcome::Detached);
        }
        crossterm::terminal::enable_raw_mode()?;
        self.owns_modes = true;
        Ok(SuspendOutcome::Resumed)
    }

    pub(super) fn new() -> io::Result<Self> {
        if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
            return Err(io::Error::other("UI host needs terminal input and output"));
        }
        // Reopen each terminal independently. A duplicate would share file status
        // flags with the launcher, which could block the reactor by clearing O_NONBLOCK.
        // These paths also preserve stdin and stdout when they are different terminals.
        let input = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
            .open("/proc/self/fd/0")?;
        let output = OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
            .open("/proc/self/fd/1")?;
        // SAFETY: both registrations take ownership of independently opened descriptors.
        let (input, output) = unsafe {
            (
                AsyncFd::register(input.into())?,
                AsyncFd::register(output.into())?,
            )
        };
        crossterm::terminal::enable_raw_mode()?;
        Ok(Self {
            input,
            output,
            owns_modes: true,
        })
    }
}

impl Drop for RealTerminal {
    fn drop(&mut self) {
        if self.owns_modes {
            let _ = crossterm::terminal::disable_raw_mode();
            let _ = io::stdout().write_all(RESET_TERMINAL);
            let _ = io::stdout().flush();
        }
    }
}
