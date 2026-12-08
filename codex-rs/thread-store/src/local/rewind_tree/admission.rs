//! Recovery reads only the physical suffix written after the last checkout or provisional edit.

use std::collections::HashMap;
use std::io::BufRead;
use std::io::BufReader;
use std::io::Seek;
use std::io::SeekFrom;
use std::path::Path;

use codex_protocol::ThreadId;
use codex_protocol::items::TurnItem;
use codex_protocol::protocol::EventMsg;
use codex_rollout::RolloutItem;
use codex_state::thread_rewind::RewindPrompt;

use super::LocalThreadStore;
use super::conflict;
use super::internal;
use crate::ThreadStoreResult;

#[derive(Default)]
pub(in crate::local) struct RewindWatch {
    direct_prompt: Option<(String, String)>,
}

impl RewindWatch {
    /// Only a matching direct completion can trigger the once-per-checkout physical suffix read.
    pub(in crate::local) fn tracks_completion(&mut self, items: &[RolloutItem]) -> bool {
        let mut matched = false;
        for item in items {
            match item {
                RolloutItem::ResponseItem(envelope) => {
                    if let Some(marker) = envelope
                        .metadata
                        .as_ref()
                        .and_then(|meta| meta.direct_user_turn.as_ref())
                    {
                        self.direct_prompt = Some((marker.turn_id.clone(), marker.item_id.clone()));
                    }
                }
                RolloutItem::EventMsg {
                    event: EventMsg::ItemCompleted(event),
                    ..
                } => {
                    if let TurnItem::UserMessage(user) = &event.item
                        && self
                            .direct_prompt
                            .as_ref()
                            .is_some_and(|(turn, item)| turn == &event.turn_id && item == &user.id)
                    {
                        matched = true;
                    }
                }
                _ => {}
            }
        }
        matched
    }
}

pub(in crate::local) async fn observe_user_prompt(
    store: &LocalThreadStore,
    thread_id: ThreadId,
    path: &Path,
) -> ThreadStoreResult<bool> {
    let Some(db) = store.state_db().await else {
        return Ok(false);
    };
    let Some(watch) = db.rewind_watch(thread_id).await.map_err(internal)? else {
        return Ok(false);
    };
    let path = codex_rollout::existing_rollout_path(path)
        .await
        .ok_or_else(|| conflict(thread_id))?;
    let rollout_id =
        codex_rollout::rollout_id_from_path(&path).ok_or_else(|| conflict(thread_id))?;
    if codex_rollout::rollout_id_from_path(&watch.stored_path) != Some(rollout_id) {
        return Err(conflict(thread_id));
    }
    let offset = watch.offset;
    let read_path = path.clone();
    let found =
        tokio::task::spawn_blocking(move || find_prompt(&read_path, thread_id, rollout_id, offset))
            .await
            .map_err(internal)??;
    if let Some(prompt) = found {
        // The existing flush made both records readable; sync the filesystem before SQLite
        // publishes an alternative which relies on these exact bytes.
        tokio::fs::File::open(&path)
            .await
            .map_err(internal)?
            .sync_data()
            .await
            .map_err(internal)?;
        let admitted = db
            .record_rewind_prompt(thread_id, &watch, prompt)
            .await
            .map_err(internal)?;
        return Ok(!admitted);
    }
    Ok(true)
}

pub(in crate::local) async fn recover_before_resume(
    store: &LocalThreadStore,
    thread_id: ThreadId,
    path: &Path,
) -> ThreadStoreResult<Option<RewindWatch>> {
    let Some(db) = store.state_db().await else {
        return Ok(None);
    };
    if db.rewind_generation(thread_id).await.map_err(internal)? == 0 {
        return Ok(None);
    }
    let current = super::metadata(&db, thread_id).await?;
    if codex_rollout::rollout_id_from_path(path)
        != codex_rollout::rollout_id_from_path(&current.rollout_path)
    {
        return Err(conflict(thread_id));
    }
    match observe_user_prompt(store, thread_id, path).await {
        Ok(false) => return Ok(None),
        Ok(true) => {}
        Err(error) => {
            // Writing to the known current history remains possible even when branch bookkeeping
            // is unhealthy. A future checkout/edit repeats reconciliation and fails closed.
            tracing::warn!("failed to reconcile rewind tree of {thread_id}: {error}");
        }
    }
    Ok(Some(RewindWatch::default()))
}

pub(super) fn is_opening_user_boundary(
    path: &Path,
    offset: u64,
    turn_id: &str,
) -> ThreadStoreResult<bool> {
    let input = codex_rollout::open_rollout_seekable_reader(path, || false).map_err(internal)?;
    let mut records = BufReader::new(input);
    records.seek(SeekFrom::Start(offset)).map_err(internal)?;
    let mut line = Vec::new();
    records.read_until(b'\n', &mut line).map_err(internal)?;
    let record = codex_rollout::parse_rollout_line_bytes(&line).map_err(internal)?;
    Ok(match record.item {
        RolloutItem::EventMsg {
            event: EventMsg::TurnStarted(event),
            ..
        } => {
            event.turn_id == turn_id
                && event.turn_attribution.is_none_or(|attribution| {
                    matches!(
                        attribution.turn_trigger.as_deref(),
                        None | Some("composer" | "realtime" | "user")
                    )
                })
        }
        // Older paginated projections can create a turn from its first visible user item.
        // Identity and bounded visibility for these forms were checked in the item projection.
        RolloutItem::EventMsg {
            event: EventMsg::UserMessage(_),
            ..
        } => true,
        RolloutItem::EventMsg {
            event: EventMsg::ItemCompleted(event),
            ..
        } => event.turn_id == turn_id && matches!(event.item, TurnItem::UserMessage(_)),
        _ => false,
    })
}

fn find_prompt(
    path: &Path,
    thread_id: ThreadId,
    rollout_id: ThreadId,
    offset: u64,
) -> ThreadStoreResult<Option<RewindPrompt>> {
    let input = codex_rollout::open_rollout_seekable_reader(path, || false).map_err(internal)?;
    let mut records = BufReader::new(input);
    records.seek(SeekFrom::Start(offset)).map_err(internal)?;
    let mut line = Vec::new();
    let mut starts = HashMap::new();
    let mut marked = HashMap::new();
    let mut retries = Vec::new();
    while records.read_until(b'\n', &mut line).map_err(internal)? > 0 {
        if !line.ends_with(b"\n") {
            break;
        }
        line.pop();
        let record = match codex_rollout::parse_rollout_line_bytes(&line) {
            Ok(record) => record,
            Err(error) if error.is_eof() && retries.len() < 16 => {
                retries.push(std::mem::take(&mut line));
                continue;
            }
            Err(error) => return Err(internal(error)),
        };
        if !retries
            .iter()
            .all(|partial| super::super::agent_mail::retried_record_prefix(partial, &line))
        {
            return Err(internal("unproven partial record in rewind prompt witness"));
        }
        retries.clear();
        line.clear();
        match record.item {
            RolloutItem::EventMsg {
                event: EventMsg::TurnStarted(event),
                ..
            } => {
                if let Some(ordinal) = record.ordinal {
                    starts.insert(event.turn_id, ordinal);
                }
            }
            RolloutItem::ResponseItem(envelope) => {
                if let Some(marker) = envelope.metadata.and_then(|meta| meta.direct_user_turn) {
                    marked.insert(marker.turn_id, marker.item_id);
                }
            }
            RolloutItem::EventMsg {
                event: EventMsg::ItemCompleted(event),
                ..
            } if event.thread_id == thread_id => {
                if let TurnItem::UserMessage(user) = event.item
                    && marked.get(&event.turn_id) == Some(&user.id)
                {
                    let ordinal = starts.get(&event.turn_id).copied().ok_or_else(|| {
                        internal("direct user prompt has no physical turn boundary")
                    })?;
                    return Ok(Some(RewindPrompt {
                        rollout_id,
                        turn_id: event.turn_id,
                        item_id: user.id,
                        ordinal,
                    }));
                }
            }
            RolloutItem::EventMsg {
                event: EventMsg::TurnComplete(event),
                ..
            } => {
                starts.remove(&event.turn_id);
                marked.remove(&event.turn_id);
            }
            RolloutItem::EventMsg {
                event: EventMsg::TurnAborted(event),
                ..
            } => {
                if let Some(turn_id) = event.turn_id {
                    starts.remove(&turn_id);
                    marked.remove(&turn_id);
                }
            }
            _ => {}
        }
    }
    if !retries.is_empty() {
        return Err(internal(
            "unresolved partial record in rewind prompt witness",
        ));
    }
    Ok(None)
}
