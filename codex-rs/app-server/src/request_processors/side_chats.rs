//! The backend, not the TUI, owns the rollout and its index. Only an
//! explicit attachment listing pays for checking the side-chat boundary.

use super::Thread;
use super::ThreadId;
use super::ThreadRequestProcessor;
use codex_protocol::protocol::ThreadSource;
use std::collections::HashSet;

impl ThreadRequestProcessor {
    pub(super) async fn describe_side_chats(&self, page: &mut [Thread]) {
        let named: HashSet<_> = page
            .iter()
            .filter(|row| row.name.is_some())
            .filter_map(|row| ThreadId::from_string(&row.id).ok())
            .collect();
        let names = codex_rollout::find_thread_name_entries_by_ids(
            self.config.codex_home.as_path(),
            &named,
        )
        .await
        .unwrap_or_else(|err| {
            tracing::debug!(%err, "could not read side-chat name timestamps");
            std::collections::HashMap::new()
        });
        for row in page {
            let (Ok(id), Some(path)) = (ThreadId::from_string(&row.id), row.path.as_deref()) else {
                continue;
            };
            let (parent, checkpoint) = match codex_core::context::side_checkpoint(path, id).await {
                Ok(Some(timestamp)) => timestamp,
                Ok(None) => continue,
                Err(error) => {
                    tracing::warn!(%id, %error, "could not read side chat boundary");
                    continue;
                }
            };
            row.thread_source =
                Some(ThreadSource::Feature(ThreadSource::TUI_SIDE_CHAT.to_owned()).into());
            row.forked_from_id = Some(parent.to_string());
            // Show the first direct prompt instead of a name allocated at fork.
            // A later rename, even to the same text, remains authoritative.
            if names.get(&id).is_some_and(|entry| {
                row.name.as_deref() == Some(entry.thread_name.as_str())
                    && name_written_before_boundary(&entry.updated_at, &checkpoint)
            }) {
                row.name = None;
            }
        }
    }
}
fn name_written_before_boundary(written: &str, checkpoint: &str) -> bool {
    chrono::DateTime::parse_from_rfc3339(written)
        .ok()
        .zip(chrono::DateTime::parse_from_rfc3339(checkpoint).ok())
        .is_some_and(|(written, opened)| written <= opened)
}
