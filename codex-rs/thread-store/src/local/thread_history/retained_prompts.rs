//! Paginated checkpoints made before transcript stamps need the user-message
//! index. Only the frozen prefix *before* the checkpoint can witness a prompt.

use super::super::LocalThreadStore;
use super::super::rollout_lineage::RolloutLineage;
use super::sqlite_integer;
use super::thread_history_error;
use crate::ThreadStoreResult;
use codex_app_server_protocol::ThreadItemPayload;
use codex_app_server_protocol::UserInput;
use codex_protocol::items::UserMessageItem;
use codex_protocol::models::ResponseItem;
use codex_rollout::RolloutItem;
use codex_rollout::TranscriptStamp;
use futures::TryStreamExt;

pub(in crate::local) struct PromptCheckpoint {
    pub segment: usize,
    pub ordinal: u64,
}

impl PromptCheckpoint {
    pub(in crate::local) async fn recover(
        self,
        store: &LocalThreadStore,
        lineage: &RolloutLineage,
        items: &mut [RolloutItem],
    ) -> ThreadStoreResult<()> {
        let [RolloutItem::Compacted(checkpoint), ..] = items else {
            return Ok(());
        };
        let (Some(metadata), Some(history)) = (
            &mut checkpoint.resume_metadata,
            &checkpoint.replacement_history,
        ) else {
            return Ok(());
        };
        if metadata.transcript_messages.is_some() || store.state_db.is_none() {
            return Ok(());
        }
        let ids = history
            .iter()
            .filter_map(|entry| match &entry.item {
                ResponseItem::Message {
                    id: Some(id), role, ..
                } if role == "user" => Some(id.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>();
        if ids.is_empty() {
            return Ok(());
        }

        // Aliases narrow the lookup. Admission checks the content and multiplicity.
        let ids = serde_json::to_string(&ids).map_err(thread_history_error)?;
        let pool = store.thread_history_db().await?;
        let mut stamps = Vec::new();
        for (index, segment) in lineage.segments()[..=self.segment].iter().enumerate() {
            let end = if index == self.segment {
                self.ordinal
            } else if let Some(end) = segment.end_ordinal() {
                end
            } else {
                // No frozen boundary for this ancestor: do not borrow its future.
                continue;
            };
            let mut rows = sqlx::query_scalar::<_, String>(
                r"SELECT item_json FROM thread_items
                   WHERE thread_id = ?1 AND item_type = 'userMessage'
                     AND rollout_ordinal >= ?2 AND rollout_ordinal < ?3
                     AND updated_at_ordinal < ?3
                     AND json_extract(item_json, '$.sourceResponseItemId') IN
                         (SELECT value FROM json_each(?4))",
            )
            .bind(segment.rollout_id().to_string())
            .bind(sqlite_integer(segment.start_ordinal(), "rollout ordinal")?)
            .bind(sqlite_integer(end, "rollout ordinal")?)
            .bind(&ids)
            .fetch(pool);
            while let Some(json) = rows.try_next().await.map_err(thread_history_error)? {
                if let ThreadItemPayload::UserMessage {
                    id,
                    client_id,
                    content,
                    source_response_item_id,
                } = serde_json::from_str(&json).map_err(thread_history_error)?
                {
                    let prompt = UserMessageItem {
                        id,
                        client_id,
                        source_response_item_id,
                        content: content.into_iter().map(UserInput::into_core).collect(),
                    };
                    stamps.push(TranscriptStamp::prompt(&prompt).encoded());
                }
            }
        }
        metadata.transcript_messages = Some(stamps);
        Ok(())
    }
}
