//! Completed host handoffs only. The terminal reactor never opens, locks, or waits on a log.
use std::fs::OpenOptions;
use std::io;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::Semaphore;

use serde::Serialize;

use super::Failure;
use super::control::Endpoint;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Stage {
    Admission,
    Launch,
    Spawned,
    Hello,
    Connect,
}

#[derive(Serialize)]
struct Leg {
    stage: Stage,
    transport: Option<&'static str>,
    build: Option<String>,
    elapsed_ms: u64,
    reason: Option<&'static str>,
}

#[derive(Serialize)]
struct Receipt {
    version: u8,
    utc: chrono::DateTime<chrono::Utc>,
    host_revision: Option<u64>,
    trigger: &'static str,
    outcome: &'static str,
    candidate_failure: Option<Leg>,
    last_leg: Leg,
}

struct Attempt {
    trigger: &'static str,
    start: Instant,
    stage: Stage,
    transport: Option<&'static str>,
    build: Option<String>,
    candidate_failure: Option<Leg>,
}

impl Attempt {
    fn leg(&mut self, reason: Option<&'static str>) -> Leg {
        Leg {
            stage: self.stage,
            transport: self.transport,
            build: self.build.take(),
            elapsed_ms: u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX),
            reason,
        }
    }
}

pub(super) struct Receipts {
    directory: PathBuf,
    writers: Arc<Semaphore>,
    current: Option<Attempt>,
}

impl Receipts {
    pub(super) fn new(home: &Path) -> Self {
        Self {
            directory: home.join("log/ui-reload"),
            writers: Arc::new(Semaphore::new(8)),
            current: None,
        }
    }

    pub(super) fn begin(&mut self, trigger: &'static str) {
        self.current = Some(Attempt {
            trigger,
            start: Instant::now(),
            stage: Stage::Admission,
            transport: None,
            build: None,
            candidate_failure: None,
        });
    }

    pub(super) fn launch(&mut self, executable: &Path) {
        if let Some(a) = &mut self.current {
            a.stage = Stage::Launch;
            // Record only a revision or a short Lands bundle digest, never a path.
            a.build = executable
                .parent()
                .and_then(Path::parent)
                .and_then(Path::file_name)
                .and_then(|name| name.to_str())
                .and_then(|name| {
                    if name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit()) {
                        Some(&name[..12])
                    } else {
                        name.strip_prefix("codex-")?.rsplit('-').next()
                    }
                })
                .filter(|hash| {
                    (12..=40).contains(&hash.len()) && hash.bytes().all(|b| b.is_ascii_hexdigit())
                })
                .map(str::to_owned);
        }
    }

    pub(super) fn reached(&mut self, stage: Stage) {
        if let Some(a) = &mut self.current {
            a.stage = a.stage.max(stage);
        }
    }

    pub(super) fn connect(&mut self, endpoint: &Endpoint) {
        self.reached(Stage::Connect);
        if let Some(a) = &mut self.current {
            a.transport = Some(match endpoint {
                Endpoint::Unix(_) => "unix",
                Endpoint::WebSocket { .. } => "websocket",
                Endpoint::Ssh { .. } => "ssh",
            });
        }
    }

    pub(super) fn rollback(&mut self, failure: &Failure) {
        if let Some(a) = &mut self.current {
            a.candidate_failure = Some(a.leg(Some(failure.code())));
            a.start = Instant::now();
            a.transport = None;
        }
    }

    pub(super) fn finish(&mut self, outcome: &'static str, reason: Option<&'static str>) {
        let Some(mut a) = self.current.take() else {
            return;
        };
        let outcome = if outcome == "ready" && a.candidate_failure.is_some() {
            "fallback_ready"
        } else {
            outcome
        };
        let receipt = Receipt {
            version: 1,
            utc: chrono::Utc::now(),
            host_revision: codex_install_context::Distribution::running()
                .and_then(codex_install_context::Distribution::tui_revision),
            trigger: a.trigger,
            outcome,
            last_leg: a.leg(reason),
            candidate_failure: a.candidate_failure,
        };
        if let Ok(slot) = Arc::clone(&self.writers).try_acquire_owned() {
            let directory = self.directory.clone();
            tokio::task::spawn_blocking(move || {
                let _slot = slot;
                let _ = append(&directory, &receipt);
            });
        }
    }
}

impl Failure {
    pub(super) fn code(&self) -> &'static str {
        match self {
            Self::StartupTimedOut => "ready_timeout",
            Self::LaunchTimedOut => "launch_timeout",
            Self::Exited(_) => "worker_exit",
            Self::Resize(_) => "pty_resize",
            Self::Start(_) => "launch",
            Self::Protocol(_) => "protocol",
            Self::Checkpoint(_) => "checkpoint",
            Self::NoWorkerSlot => "slots",
        }
    }
}

fn append(directory: &Path, receipt: &Receipt) -> io::Result<()> {
    const SEGMENT_BYTES: u64 = 256 * 1024;
    let mut bytes = serde_json::to_vec(receipt)?;
    bytes.push(b'\n');
    std::fs::create_dir_all(directory)?;
    // Multiple terminal hosts share these two segments. Lock a stable inode across rotation.
    let open = |path: &Path| {
        OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(path)
    };
    let lock = open(&directory.join("writer.lock"))?;
    lock.lock()?;
    let path = directory.join("receipts.jsonl");
    let mut file = open(&path)?;
    if file.metadata()?.len() + bytes.len() as u64 > SEGMENT_BYTES {
        std::fs::rename(&path, directory.join("previous.jsonl"))?;
        file = open(&path)?;
    }
    file.write_all(&bytes)
}
