//! Authoritative accepted ordinary mail; canonical rollout admission retires its payload.
//! Terminal origin identities survive with their originating durable conversation.

mod identity;

use super::SqliteQueueStore;
use crate::MAX_QUEUE_ITEMS;
use anyhow::Result;
use anyhow::ensure;
use codex_history::ResponseItemEnvelope;
use codex_protocol::ResponseItemId;
use codex_protocol::ThreadId;
use codex_protocol::models::ResponseItem;
use codex_protocol::protocol::InterAgentCommunication;
use identity::Origin;
use sha2::Digest;
use sha2::Sha256;
use sqlx::Row;
use sqlx::sqlite::SqliteRow;
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentMailState {
    Pending(Box<PendingMail>),
    Admitted,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentMailRecord {
    pub id: ResponseItemId,
    pub root: ThreadId,
    pub sender: ThreadId,
    pub state: AgentMailState,
}

/// The row generation and replay commitment never travel separately from the
/// decoded message. A stale witness cannot retire a reinserted item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingMail {
    sequence: i64,
    recipient: ThreadId,
    digest: String,
    message: InterAgentCommunication,
}

/// Evidence from a successful append or retained canonical history.
pub struct MatchedMail<'a>(&'a PendingMail);

impl PendingMail {
    pub fn message(&self) -> &InterAgentCommunication {
        &self.message
    }

    pub fn into_message(self) -> InterAgentCommunication {
        self.message
    }

    pub fn same_message(left: &ResponseItem, right: &ResponseItem) -> bool {
        matches!((left, right), (
            ResponseItem::AgentMessage { author: sender, recipient, content, .. },
            ResponseItem::AgentMessage { author: other_sender, recipient: other_recipient, content: other_content, .. },
        ) if sender == other_sender && recipient == other_recipient && content == other_content)
    }

    fn id(&self) -> Result<&ResponseItemId> {
        self.message
            .id
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("pending mail has no inbox identity"))
    }

    pub fn find_in(
        &self,
        history: &HashMap<ResponseItemId, ResponseItemEnvelope>,
    ) -> Result<Option<MatchedMail<'_>>> {
        history
            .get(self.id()?)
            .map(|item| self.match_item(item))
            .transpose()
    }

    pub async fn persist(
        &self,
        item: &ResponseItemEnvelope,
        append: impl AsyncFnOnce(&ResponseItemEnvelope) -> Result<()>,
    ) -> Result<MatchedMail<'_>> {
        let matched = self.match_item(item)?;
        append(item).await?;
        Ok(matched)
    }

    fn match_item(&self, envelope: &ResponseItemEnvelope) -> Result<MatchedMail<'_>> {
        ensure!(
            envelope.id() == Some(self.id()?)
                && Self::same_message(&envelope.item, &self.message.to_model_input_item()),
            "canonical agent-mail identity {:?} has conflicting attribution, content or mode",
            self.message.id
        );
        Ok(MatchedMail(self))
    }
}

impl MatchedMail<'_> {
    pub async fn acknowledge(self, queue: &SqliteQueueStore) -> Result<()> {
        let pending = self.0;
        let result = sqlx::query(
            "UPDATE agent_mail SET state = 'admitted', payload_json = NULL
             WHERE sequence = ? AND recipient_thread_id = ? AND id = ? AND payload_sha256 = ?
             AND state IN ('pending', 'admitted')",
        )
        .bind(pending.sequence)
        .bind(pending.recipient.to_string())
        .bind(pending.id()?.as_str())
        .bind(&pending.digest)
        .execute(queue.pool.as_ref())
        .await?;
        ensure!(
            result.rows_affected() == 1,
            "accepted agent-mail identity disappeared, changed or was cancelled"
        );
        Ok(())
    }
}

pub const ACCEPTED_AGENT_MAIL_ID_KIND: &str = "amsg_mail";

pub fn is_accepted_agent_mail_id(id: &ResponseItemId) -> bool {
    id.strip_prefix(ACCEPTED_AGENT_MAIL_ID_KIND)
        .is_some_and(|suffix| suffix.starts_with('_'))
}

fn digest(payload: &str) -> String {
    format!("{:x}", Sha256::digest(payload.as_bytes()))
}

fn from_row(row: &SqliteRow, proposal: Option<(&Origin<'_>, &str)>) -> Result<AgentMailRecord> {
    let stored = Origin {
        root: row.try_get("root_thread_id")?,
        sender: row.try_get("sender_thread_id")?,
        recipient: row.try_get("recipient_thread_id")?,
        key: row.try_get("origin")?,
        digest: row.try_get("payload_sha256")?,
    };
    let payload: Option<&str> = row.try_get("payload_json")?;
    let stored_id = row.try_get("id")?;
    let winner = if let Some((origin, proposed)) = proposal {
        origin
            .recognize(proposed, &stored, stored_id, payload)
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "agent-mail origin was already accepted with different content or authority"
                )
            })?
    } else {
        if let Some(json) = payload {
            ensure!(
                digest(json) == stored.digest,
                "agent-mail payload digest mismatch"
            );
        }
        stored_id
    };
    let id = ResponseItemId::from_server(winner.to_owned());
    ensure!(
        is_accepted_agent_mail_id(&id),
        "invalid agent-mail identity"
    );
    let state = match (row.try_get::<&str, _>("state")?, payload) {
        ("pending", Some(json)) => {
            let mut message: InterAgentCommunication = serde_json::from_str(json)?;
            ensure!(
                message.id.is_none() && !message.trigger_turn,
                "invalid ordinary mail"
            );
            message.id = Some(id.clone());
            AgentMailState::Pending(Box::new(PendingMail {
                sequence: row.try_get("sequence")?,
                recipient: ThreadId::try_from(stored.recipient)?,
                digest: stored.digest.to_owned(),
                message,
            }))
        }
        ("admitted", None) => AgentMailState::Admitted,
        ("cancelled", None) => AgentMailState::Cancelled,
        _ => anyhow::bail!("invalid authoritative agent-mail record"),
    };
    Ok(AgentMailRecord {
        id,
        root: ThreadId::try_from(stored.root)?,
        sender: ThreadId::try_from(stored.sender)?,
        state,
    })
}

impl SqliteQueueStore {
    pub async fn accept_agent_mail(
        &self,
        id: &ResponseItemId,
        root: ThreadId,
        sender: ThreadId,
        recipient: ThreadId,
        origin: &str,
        message: &InterAgentCommunication,
    ) -> Result<AgentMailRecord> {
        ensure!(
            message.id.is_none() && !message.trigger_turn,
            "invalid ordinary mail"
        );
        let json = serde_json::to_string(message)?;
        let proposal = Origin {
            root: &root.to_string(),
            sender: &sender.to_string(),
            recipient: &recipient.to_string(),
            key: origin,
            digest: &digest(&json),
        };
        let mut tx = self.pool.begin().await?;
        // The write reserves SQLite's writer before reading the existing identity.
        // AUTOINCREMENT preserves acceptance order even after payload/tombstone cleanup.
        sqlx::query(
            "INSERT INTO agent_mail
             (id, root_thread_id, sender_thread_id, recipient_thread_id, origin,
              payload_sha256, state, payload_json)
             SELECT ?, ?, ?, ?, ?, ?, 'pending', ?
             WHERE (SELECT COUNT(*) FROM agent_mail
                    WHERE recipient_thread_id = ? AND state = 'pending') < ?
             ON CONFLICT(sender_thread_id, recipient_thread_id, origin) DO NOTHING",
        )
        .bind(id.as_str())
        .bind(proposal.root)
        .bind(proposal.sender)
        .bind(proposal.recipient)
        .bind(proposal.key)
        .bind(proposal.digest)
        .bind(&json)
        .bind(proposal.recipient)
        .bind(i64::try_from(MAX_QUEUE_ITEMS)?)
        .execute(tx.as_mut())
        .await?;
        let row = sqlx::query(
            "SELECT * FROM agent_mail
             WHERE sender_thread_id = ? AND recipient_thread_id = ? AND origin = ?",
        )
        .bind(proposal.sender)
        .bind(proposal.recipient)
        .bind(proposal.key)
        .fetch_optional(tx.as_mut())
        .await?
        .ok_or_else(|| anyhow::anyhow!("ordinary agent-mail inbox is full"))?;
        let record = from_row(&row, Some((&proposal, &json)))?;
        tx.commit().await?;
        Ok(record)
    }

    pub async fn agent_mail(
        &self,
        recipient: ThreadId,
        id: &ResponseItemId,
    ) -> Result<Option<AgentMailRecord>> {
        sqlx::query("SELECT * FROM agent_mail WHERE recipient_thread_id = ? AND id = ?")
            .bind(recipient.to_string())
            .bind(id.as_str())
            .fetch_optional(self.pool.as_ref())
            .await?
            .as_ref()
            .map(|row| from_row(row, None))
            .transpose()
    }

    pub async fn pending_agent_mail(&self, recipient: ThreadId) -> Result<Vec<AgentMailRecord>> {
        sqlx::query(
            "SELECT * FROM agent_mail
             WHERE recipient_thread_id = ? AND state = 'pending' ORDER BY sequence",
        )
        .bind(recipient.to_string())
        .fetch_all(self.pool.as_ref())
        .await?
        .iter()
        .map(|row| from_row(row, None))
        .collect()
    }

    pub async fn pending_agent_mail_recipients(&self) -> Result<Vec<(ThreadId, ThreadId)>> {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT root_thread_id, recipient_thread_id FROM agent_mail
             WHERE state = 'pending' GROUP BY root_thread_id, recipient_thread_id
             ORDER BY MIN(sequence)",
        )
        .fetch_all(self.pool.as_ref())
        .await?;
        rows.into_iter()
            .map(|(root, recipient)| {
                Ok((ThreadId::try_from(root)?, ThreadId::try_from(recipient)?))
            })
            .collect()
    }

    pub async fn cancel_agent_mail_recipients(&self, recipients: &[ThreadId]) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        for recipient in recipients {
            sqlx::query(
                "UPDATE agent_mail SET state = 'cancelled', payload_json = NULL
                 WHERE recipient_thread_id = ? AND state = 'pending'",
            )
            .bind(recipient.to_string())
            .execute(tx.as_mut())
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn delete_thread_agent_mail(&self, thread: ThreadId) -> Result<()> {
        // Explicit conversation deletion cancels its pending obligations and identities.
        // Retirement keeps originating histories, so it only cancels recipient obligations.
        sqlx::query(
            "DELETE FROM agent_mail
             WHERE sender_thread_id = ? OR recipient_thread_id = ? OR root_thread_id = ?",
        )
        .bind(thread.to_string())
        .bind(thread.to_string())
        .bind(thread.to_string())
        .execute(self.pool.as_ref())
        .await?;
        Ok(())
    }
}
