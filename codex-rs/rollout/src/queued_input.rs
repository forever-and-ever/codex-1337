use std::io;
use std::path::Path;

use codex_history::QueueDisposition;
use codex_history::QueueReceipts;
use codex_history::QueuedInputReceipt;
use codex_history::empty_queue_receipts;
use serde_json::Value;

use crate::RolloutItem;
use crate::compression::existing_rollout_path;
use crate::compression::read_rollout_lines;
use crate::decode_rollout_line;

/// Classify only the retained record itself, never its context projection.
pub fn queue_disposition(item: RolloutItem) -> Option<(QueuedInputReceipt, QueueDisposition)> {
    match item {
        RolloutItem::ResponseItem(envelope) => {
            Some((envelope.metadata?.queued_input?, QueueDisposition::Input))
        }
        RolloutItem::QueuedInputRejected(receipt) => Some((receipt, QueueDisposition::Veto)),
        _ => None,
    }
}

/// Scans one canonical rollout generation. Legacy event types need not decode,
/// but malformed JSON or an invalid receipt-bearing input makes absence unknowable.
pub async fn read_queued_input_receipts(path: &Path) -> io::Result<QueueReceipts> {
    let path = existing_rollout_path(path).await.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("rollout {} is missing", path.display()),
        )
    })?;
    let receipts = read_rollout_lines(&path, |lines| {
        let mut receipts = empty_queue_receipts();
        for line in lines {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let value: Value = serde_json::from_str(&line).map_err(invalid_history)?;
            if !value.is_object() {
                return Err(invalid_history("rollout record is not an object"));
            }
            let input = value.pointer("/metadata/queued_input").is_some();
            let veto = value.get("type").and_then(Value::as_str) == Some("queued_input_rejected");
            if !input && !veto {
                continue;
            }
            if input && veto {
                return Err(invalid_history("ambiguous queue disposition"));
            }
            let item = decode_rollout_line(value).map_err(invalid_history)?.item;
            let (receipt, disposition) = queue_disposition(item)
                .ok_or_else(|| invalid_history("invalid canonical queue receipt"))?;
            if !receipts.record(receipt, disposition) {
                return Err(invalid_history("conflicting queue disposition"));
            }
        }
        Ok(receipts)
    })
    .await?;
    if !receipts.is_empty() {
        // The prior worker can die after an intact receipt reaches the file but before its
        // sync. Recovery must establish durability too, before it authorizes queue cleanup.
        tokio::fs::File::open(&path).await?.sync_all().await?;
        #[cfg(unix)]
        sync_rollout_directories(&path).await?;
    }
    Ok(receipts)
}

#[cfg(unix)]
async fn sync_rollout_directories(path: &Path) -> io::Result<()> {
    let mut directories = path.ancestors().skip(1);
    for directory in directories.by_ref() {
        tokio::fs::File::open(directory).await?.sync_all().await?;
        if directory.file_name().is_some_and(|name| {
            name == crate::SESSIONS_SUBDIR || name == crate::ARCHIVED_SESSIONS_SUBDIR
        }) {
            break;
        }
    }
    if let Some(home) = directories.next() {
        tokio::fs::File::open(home).await?.sync_all().await?;
    }
    Ok(())
}

fn invalid_history(message: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_string())
}
