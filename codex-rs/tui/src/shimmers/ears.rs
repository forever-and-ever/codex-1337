//! Short leases on the speakers' `PipeWire` monitor, renewed by animated captions.
//! Passive recording neither wakes a suspended sink nor keeps it awake.

use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::time::Duration;

use libshimmer::SAMPLE_RATE;
use tokio::io::AsyncBufReadExt as _;
use tokio::io::AsyncReadExt as _;
use tokio::io::BufReader;
use tokio::process::Command;
use tokio::sync::watch;
use tokio::time::Instant;

/// Stop even if the status row disappears without a final paint.
const LEASE: Duration = Duration::from_secs(1);
/// A quarter second of mono samples.
const KEEP: usize = 12_000;
type Heard = Arc<Mutex<Vec<f32>>>;

pub(super) struct Ears {
    deadline: watch::Sender<Instant>,
    heard: Heard,
}

impl Ears {
    pub(super) fn can_hear() -> bool {
        static CAN: LazyLock<bool> = LazyLock::new(|| {
            let remote = std::env::var_os("PIPEWIRE_REMOTE").unwrap_or_else(|| "pipewire-0".into());
            std::env::var_os("PIPEWIRE_RUNTIME_DIR")
                .or_else(|| std::env::var_os("XDG_RUNTIME_DIR"))
                .is_some_and(|dir| Path::new(&dir).join(remote).exists())
                && std::env::var_os("PATH").is_some_and(|path| {
                    ["pw-record", "pactl"].iter().all(|tool| {
                        std::env::split_paths(&path).any(|dir| dir.join(tool).is_file())
                    })
                })
        });
        *CAN
    }

    pub(super) fn renew(slot: &mut Option<Self>) {
        let until = Instant::now() + LEASE;
        if let Some(ears) = slot
            && ears.deadline.send(until).is_ok()
        {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let (deadline, frames) = watch::channel(until);
        let heard = Heard::default();
        let samples = Arc::clone(&heard);
        runtime.spawn(async move { while_visible(frames, capture(&samples)).await });
        *slot = Some(Self { deadline, heard });
    }

    pub(super) fn drain(&self) -> Vec<f32> {
        std::mem::take(&mut *self.heard.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

async fn while_visible(mut frames: watch::Receiver<Instant>, monitor: impl Future) {
    let expired = async {
        loop {
            let deadline = *frames.borrow_and_update();
            if deadline <= Instant::now()
                || !matches!(
                    tokio::time::timeout_at(deadline, frames.changed()).await,
                    Ok(Ok(()))
                )
            {
                break;
            }
        }
    };
    tokio::pin!(expired);
    tokio::select! {
        biased;
        () = &mut expired => {}
        // A broken audio service must not trigger another spawn on every frame.
        _ = monitor => expired.await,
    }
}

fn pactl() -> Command {
    let mut command = Command::new("pactl");
    command
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    command
}

/// Follow the playing sink. In silence, stay put (initially on the default sink).
async fn capture(heard: &Heard) -> Option<()> {
    let mut subscription = pactl()
        .arg("subscribe")
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let mut events = BufReader::new(subscription.stdout.take()?).lines();
    let mut sink = playing_sink(None).await;
    loop {
        let next = {
            let recording = record(sink.as_deref(), heard);
            tokio::pin!(recording);
            loop {
                tokio::select! {
                    result = &mut recording => return result,
                    event = events.next_line() => {
                        if event.ok()??.contains(" on sink #")
                            && let Some(next) = playing_sink(sink.as_deref()).await
                            && sink.as_deref() != Some(&next)
                        {
                            break next;
                        }
                    }
                }
            }
        };
        sink = Some(next);
    }
}

async fn record(sink: Option<&str>, heard: &Heard) -> Option<()> {
    let mut command = Command::new("pw-record");
    command.args([
        "--raw",
        "--format",
        "f32",
        "--channels",
        "1",
        "--rate",
        &SAMPLE_RATE.to_string(),
    ]);
    if let Some(sink) = sink {
        command.args(["--target", sink]);
    }
    let mut recorder = command
        .args([
            "--properties",
            "{ stream.capture.sink = true node.passive = true node.name = codex-tui-ears }",
            "-",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let mut sound = recorder.stdout.take()?;
    let mut bytes = [0; 4 * 256];
    loop {
        sound.read_exact(&mut bytes).await.ok()?;
        let (samples, _) = bytes.as_chunks::<4>();
        let mut heard = heard.lock().unwrap_or_else(PoisonError::into_inner);
        heard.extend(samples.iter().copied().map(f32::from_le_bytes));
        let stale = heard.len().saturating_sub(KEEP);
        heard.drain(..stale);
    }
}

async fn playing_sink(current: Option<&str>) -> Option<String> {
    let listing = pactl()
        .args(["list", "short", "sinks"])
        .output()
        .await
        .ok()?;
    let listing = String::from_utf8_lossy(&listing.stdout);
    let mut playing = listing.lines().filter_map(|line| {
        let mut fields = line.split('\t');
        let sink = fields.nth(1)?;
        (fields.nth(2)? == "RUNNING").then_some(sink)
    });
    let first = playing.next()?;
    Some(
        playing
            .find(|sink| Some(*sink) == current)
            .unwrap_or(first)
            .to_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn only_live_paints_hold_the_monitor() {
        let (frames, lease) = watch::channel(Instant::now() + LEASE);
        let session = tokio::spawn(while_visible(lease, std::future::pending::<()>()));
        tokio::time::sleep(LEASE / 2).await;
        frames.send(Instant::now() + LEASE).unwrap();
        tokio::time::sleep(LEASE / 2).await;
        assert!(!session.is_finished());
        tokio::time::timeout(LEASE, session).await.unwrap().unwrap();

        // Deselection before the task's first poll must not start a subprocess.
        let (frames, lease) = watch::channel(Instant::now() + LEASE);
        drop(frames);
        let mut started = false;
        while_visible(lease, async {
            started = true;
        })
        .await;
        assert!(!started);
    }
}
