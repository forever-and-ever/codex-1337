//! Checkpoint-reader admission is separate from the stable host/worker transport.
//! A legacy probe only establishes support for checkpoints without extensions.
//! The opt-in reply is one canonical JSON array of strictly increasing positive
//! reader versions followed by a newline. Bound both its size and its lifetime.

use super::retained::LEGACY_CHECKPOINT;
use super::retained::PROTOCOL;
use std::io;
use std::path::Path;
use std::path::PathBuf;
use std::process::ExitStatus;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt;

pub(super) const BUDGET: Duration = Duration::from_secs(/*secs*/ 1);
const MAX_OUTPUT: u64 = 256;

/// The worker's path is a hint, never permission to run a program. Resolve
/// the desktop's selector independently, including for manual recovery.
async fn selected(candidate: &Path) -> io::Result<PathBuf> {
    if !crate::controller::active() {
        return tokio::fs::canonicalize(candidate).await;
    }
    let invalid = || io::Error::other("Not the selected Lands UI");
    let running = codex_install_context::Distribution::running().ok_or_else(invalid)?;
    let entry = running.entrypoint();
    let root = Path::new("/opt/distributions");
    let link = tokio::fs::read_link(root.join("switch/current")).await?;
    let id = link
        .to_str()
        .and_then(|path| path.strip_prefix("../"))
        .ok_or_else(invalid)?;
    if id.len() != 64 || !id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(invalid());
    }
    let image = root.join(id).join("bin/codex-land");
    if (candidate != entry && candidate != image)
        || tokio::fs::canonicalize(&entry).await? != image
        || !codex_install_context::Distribution::of(&image)?.is_some_and(|build| {
            build.channel() == running.channel() && build.tui_revision().is_some()
        })
    {
        return Err(invalid());
    }
    Ok(image)
}

pub(super) async fn admit(candidate: &Path, version: u32) -> io::Result<PathBuf> {
    let check = async {
        let candidate = selected(candidate).await?;
        let (status, bytes) = query(&candidate, &["--checkpoint-versions"]).await?;
        if status.success() {
            let versions: Vec<u32> = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
            let mut canonical = serde_json::to_vec(&versions).map_err(io::Error::other)?;
            canonical.push(b'\n');
            if versions.first().is_none_or(|version| *version == 0)
                || versions.windows(2).any(|pair| pair[0] >= pair[1])
                || bytes != canonical
            {
                return Err(io::Error::other(
                    "Invalid UI checkpoint-version probe output",
                ));
            }
            if versions.contains(&version) {
                if crate::controller::active() {
                    return selected(&candidate).await;
                }
                return Ok(candidate);
            }
        } else if !crate::controller::active() && version == LEGACY_CHECKPOINT {
            let (status, bytes) = query(&candidate, &[]).await?;
            if status.success() && bytes == format!("{PROTOCOL}\n").as_bytes() {
                return Ok(candidate);
            }
        }
        Err(io::Error::other(
            "Installed UI cannot read this checkpoint version",
        ))
    };
    tokio::time::timeout(BUDGET, check)
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "UI checkpoint probe timed out"))?
}

async fn query(candidate: &Path, options: &[&str]) -> io::Result<(ExitStatus, Vec<u8>)> {
    let mut child = tokio::process::Command::new(candidate)
        .args(["debug", "tui-reload-probe"])
        .args(options)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut bytes = Vec::new();
    child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("Missing UI probe output pipe"))?
        .take(MAX_OUTPUT + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() as u64 > MAX_OUTPUT {
        return Err(io::Error::other(
            "UI checkpoint-version probe output is too large",
        ));
    }
    Ok((child.wait().await?, bytes))
}
