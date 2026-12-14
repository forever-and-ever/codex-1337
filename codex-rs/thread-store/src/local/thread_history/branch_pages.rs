use super::projection_state;
use std::collections::HashMap;
use std::path::PathBuf;

use codex_protocol::ThreadId;
use serde::Deserialize;
use serde::Serialize;
use sqlx::QueryBuilder;
use sqlx::Sqlite;
use sqlx::SqlitePool;

use super::super::LocalThreadStore;
use super::super::rewind_tree::selected_path;
use super::super::rollout_lineage::LineageWalk;
use super::super::rollout_lineage::RolloutLineageSegment;
use super::TurnReadOptions;
use super::read::CursorScope;
use super::read::HistoryCursor;
use super::read::ItemReadWindow;
use super::read::StoredTurnRow;
use super::read::TurnReadView;
use super::read::invalid_cursor;
use super::read::list_items_in_lineage;
use super::read::list_turns_in_lineage;
use super::read::stored_thread_item_row;
use super::read::validate_thread_for_paginated_reads;
use super::sqlite_integer;
use super::thread_history_error;
use super::turn_lookup::query_turn_row;
use crate::ItemPage;
use crate::ItemSortKey;
use crate::ListItemsParams;
use crate::ListItemsPosition;
use crate::ListTurnsParams;
use crate::RewindBranchId;
use crate::StoredTurnItemsView;
use crate::ThreadStoreError;
use crate::ThreadStoreResult;
use crate::TurnPage;

#[derive(Deserialize, Serialize)]
struct BranchCursorScope {
    end_byte_offset: u64,
    turn_id: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct BranchCursor<S> {
    scope: S,
    position: HistoryCursor,
}

impl BranchCursorScope {
    async fn capture(
        store: &LocalThreadStore,
        leaf: RewindBranchId,
        turn_id: Option<String>,
    ) -> ThreadStoreResult<Self> {
        let end_byte_offset = Self::offset(store, leaf).await?;
        Ok(Self {
            end_byte_offset,
            turn_id,
        })
    }

    async fn offset(store: &LocalThreadStore, leaf: RewindBranchId) -> ThreadStoreResult<u64> {
        projection_state(store, leaf.0)
            .await?
            .map(|state| state.next_byte_offset)
            .ok_or_else(|| ThreadStoreError::Conflict {
                message: "selected branch projection changed during the read".to_string(),
            })
    }

    async fn validate_unchanged(
        &self,
        store: &LocalThreadStore,
        leaf: RewindBranchId,
    ) -> ThreadStoreResult<()> {
        if Self::offset(store, leaf).await? != self.end_byte_offset {
            return Err(ThreadStoreError::Conflict {
                message: "selected branch history changed during the read".to_string(),
            });
        }
        Ok(())
    }

    fn open(&self, cursor: &str, thread_id: ThreadId) -> ThreadStoreResult<HistoryCursor> {
        let BranchCursor {
            scope,
            mut position,
        }: BranchCursor<BranchCursorScope> =
            serde_json::from_str(cursor).map_err(|_| invalid_cursor("invalid branch position"))?;
        if scope.turn_id != self.turn_id || position.requested_thread_id != thread_id {
            return Err(invalid_cursor(
                "position belongs to a different thread or turn",
            ));
        }
        if scope.end_byte_offset != self.end_byte_offset {
            return Err(invalid_cursor(
                "branch history version changed; reload without a cursor",
            ));
        }
        position.include_anchor = false;
        Ok(position)
    }

    fn seal(&self, cursor: Option<String>) -> ThreadStoreResult<Option<String>> {
        cursor
            .map(|cursor| {
                let mut position: HistoryCursor =
                    serde_json::from_str(&cursor).map_err(thread_history_error)?;
                // Switching directions must not revisit the edge of the displayed page.
                position.include_anchor = false;
                serde_json::to_string(&BranchCursor {
                    scope: self,
                    position,
                })
                .map_err(thread_history_error)
            })
            .transpose()
    }
}

pub(in crate::local) async fn list_branch_turns(
    store: &LocalThreadStore,
    params: ListTurnsParams,
    leaf: RewindBranchId,
    anchor_turn_id: Option<&str>,
) -> ThreadStoreResult<TurnPage> {
    validate_thread_for_paginated_reads(
        store,
        params.thread_id,
        params.include_archived,
        "list_branch_turns",
    )
    .await?;
    let path = selected_path(store, params.thread_id, leaf).await?;
    list_branch_turns_at(store, params, leaf, anchor_turn_id, path).await
}

pub(super) async fn list_branch_turns_at(
    store: &LocalThreadStore,
    params: ListTurnsParams,
    leaf: RewindBranchId,
    anchor_turn_id: Option<&str>,
    path: PathBuf,
) -> ThreadStoreResult<TurnPage> {
    let mut lineage = LineageWalk::for_history_page_at(store, params.thread_id, Some(path));
    validate_leaf(&mut lineage, leaf).await?;
    let scope = BranchCursorScope::capture(store, leaf, None).await?;
    let cursor = match (anchor_turn_id, params.cursor.as_deref()) {
        (Some(_), Some(_)) => {
            return Err(ThreadStoreError::InvalidRequest {
                message: "anchorTurnId and cursor are mutually exclusive".to_string(),
            });
        }
        (Some(turn_id), None) => {
            let pool = store.thread_history_db().await?;
            Some(anchor_cursor(pool, &mut lineage, params.thread_id, turn_id).await?)
        }
        (None, Some(cursor)) => {
            let position = scope.open(cursor, params.thread_id)?;
            if position.scope != CursorScope::Turns {
                return Err(invalid_cursor("not a branch turn position"));
            }
            Some(position)
        }
        (None, None) => None,
    };
    let view = match params.items_view {
        StoredTurnItemsView::NotLoaded => TurnReadView::NotLoaded,
        StoredTurnItemsView::Summary => TurnReadView::Dialogue,
    };
    let mut page = list_turns_in_lineage(
        store,
        &mut lineage,
        params,
        cursor,
        view,
        TurnReadOptions::default(),
    )
    .await?;
    scope.validate_unchanged(store, leaf).await?;
    page.next_cursor = scope.seal(page.next_cursor)?;
    page.backwards_cursor = scope.seal(page.backwards_cursor)?;
    Ok(page)
}

/// A visible source item, not the first user item left after clipping a fork.
pub(super) struct Opening {
    path: PathBuf,
    offset: u64,
    item: String,
}

impl Opening {
    pub(super) fn visible<'a>(
        segment: &RolloutLineageSegment,
        offset: Option<i64>,
        first: Option<&String>,
        mut items: impl Iterator<Item = &'a crate::StoredThreadItem>,
    ) -> Option<Self> {
        let first = first?;
        // Dialogue queries enforce the source segment's creation and update boundaries.
        items.any(|item| &item.item_id == first).then_some(())?;
        Some(Self {
            path: segment.rollout_path.clone(),
            offset: u64::try_from(offset?).ok()?,
            item: first.clone(),
        })
    }
}

/// Read only physical turn starts from the segments the page actually visited. A synthetic
/// boundary row carries the witness from the same ancestor that supplied its dialogue.
pub(super) async fn verified_openings(
    openings: Vec<(String, Opening)>,
) -> ThreadStoreResult<std::collections::BTreeMap<String, String>> {
    if openings.is_empty() {
        return Ok(std::collections::BTreeMap::new());
    }
    tokio::task::spawn_blocking(move || {
        let mut by_path = HashMap::<_, Vec<_>>::new();
        for (turn, Opening { path, offset, item }) in openings {
            by_path.entry(path).or_default().push((offset, turn, item));
        }
        let mut editable = std::collections::BTreeMap::new();
        for (path, mut offsets) in by_path {
            let input = codex_rollout::open_rollout_seekable_reader(&path, || false)
                .map_err(thread_history_error)?;
            let mut records = std::io::BufReader::new(input);
            offsets.sort_unstable_by_key(|(offset, _, _)| *offset);
            for (offset, turn, item) in offsets {
                if super::super::rewind_tree::is_opening_user_boundary(&mut records, offset, &turn)?
                {
                    editable.insert(turn, item);
                }
            }
        }
        Ok(editable)
    })
    .await
    .map_err(thread_history_error)?
}

pub(in crate::local) async fn list_branch_items(
    store: &LocalThreadStore,
    params: ListItemsParams,
    leaf: RewindBranchId,
) -> ThreadStoreResult<ItemPage> {
    validate_thread_for_paginated_reads(
        store,
        params.thread_id,
        params.include_archived,
        "list_branch_items",
    )
    .await?;
    let path = selected_path(store, params.thread_id, leaf).await?;
    list_branch_items_at(store, params, leaf, path).await
}

pub(super) async fn list_branch_items_at(
    store: &LocalThreadStore,
    mut params: ListItemsParams,
    leaf: RewindBranchId,
    path: PathBuf,
) -> ThreadStoreResult<ItemPage> {
    if params.sort_key != ItemSortKey::CreatedAtOrdinal
        || params.after_updated_at_ordinal.is_some()
        || params.before_updated_at_ordinal.is_some()
    {
        return Err(ThreadStoreError::InvalidRequest {
            message: "branch item pages use creation order without update replay".to_string(),
        });
    }
    let mut lineage = LineageWalk::for_history_page_at(store, params.thread_id, Some(path));
    validate_leaf(&mut lineage, leaf).await?;
    let scope = BranchCursorScope::capture(store, leaf, params.turn_id.clone()).await?;
    if let Some(ListItemsPosition::Cursor(cursor)) = &mut params.position {
        *cursor = serde_json::to_string(&scope.open(cursor, params.thread_id)?)
            .map_err(thread_history_error)?;
    }
    let mut page =
        list_items_in_lineage(store, &mut lineage, params, ItemReadWindow::FrozenSnapshots).await?;
    scope.validate_unchanged(store, leaf).await?;
    page.next_cursor = scope.seal(page.next_cursor)?;
    page.backwards_cursor = scope.seal(page.backwards_cursor)?;
    Ok(page)
}

async fn validate_leaf(
    lineage: &mut LineageWalk<'_>,
    leaf: RewindBranchId,
) -> ThreadStoreResult<()> {
    if lineage.history_leaf_id().await? != leaf.0 {
        return Err(ThreadStoreError::Conflict {
            message: "selected branch history no longer resolves to its leaf".to_string(),
        });
    }
    Ok(())
}

async fn anchor_cursor(
    pool: &SqlitePool,
    lineage: &mut LineageWalk<'_>,
    thread_id: ThreadId,
    turn_id: &str,
) -> ThreadStoreResult<HistoryCursor> {
    let mut depth = 0;
    while let Some((segment, _)) = lineage.at_depth(depth).await? {
        if let Some(turn) = query_turn_row(pool, segment, turn_id).await? {
            return Ok(HistoryCursor {
                requested_thread_id: thread_id,
                leaf_id: lineage.history_leaf_id().await?,
                rollout_ordinal: u64::try_from(turn.rollout_ordinal)
                    .map_err(thread_history_error)?,
                include_anchor: true,
                scope: CursorScope::Turns,
            });
        }
        depth += 1;
    }
    Err(ThreadStoreError::InvalidRequest {
        message: format!("turn not found on selected branch: {turn_id}"),
    })
}

pub(super) async fn load_dialogue_items(
    pool: &SqlitePool,
    segment: &RolloutLineageSegment,
    turns: &mut [StoredTurnRow],
) -> ThreadStoreResult<()> {
    if turns.is_empty() {
        return Ok(());
    }
    let mut query = QueryBuilder::<Sqlite>::new(
        "SELECT turn_id, item_id, rollout_ordinal, updated_at_ordinal, created_at_ms, started_at_ms, completed_at_ms, item_json \
         FROM thread_items INDEXED BY idx_thread_items_by_turn_page WHERE thread_id = ",
    );
    query
        .push_bind(segment.rollout_id().to_string())
        .push(" AND turn_id IN (");
    let mut ids = query.separated(", ");
    for turn in turns.iter() {
        ids.push_bind(&turn.turn_id);
    }
    ids.push_unseparated(")");
    query
        .push(" AND rollout_ordinal >= ")
        .push_bind(sqlite_integer(segment.start_ordinal(), "rollout ordinal")?);
    if let Some(end) = segment.end_ordinal() {
        let end = sqlite_integer(end, "rollout ordinal")?;
        query
            .push(" AND rollout_ordinal < ")
            .push_bind(end)
            .push(" AND updated_at_ordinal < ")
            .push_bind(end);
    }
    query.push(
        " AND (item_type IN ('userMessage', 'enteredReviewMode', 'exitedReviewMode') OR (item_type = '' AND json_extract(item_json, '$.type') IN ('userMessage', 'enteredReviewMode', 'exitedReviewMode'))) \
         ORDER BY rollout_ordinal",
    );
    let rows = query
        .build()
        .fetch_all(pool)
        .await
        .map_err(thread_history_error)?;
    drop(query);
    let mut by_turn = HashMap::<_, Vec<_>>::new();
    for row in rows {
        let row = stored_thread_item_row(row)?;
        by_turn
            .entry(row.item.turn_id.clone())
            .or_default()
            .push((row.position.rollout_ordinal, row.item));
    }
    for turn in turns {
        let mut items = by_turn.remove(&turn.turn_id).unwrap_or_default();
        if let Some(answer) = std::mem::take(&mut turn.summary_items)
            .into_iter()
            .find(|(_, item)| Some(&item.item_id) == turn.final_agent_item_id.as_ref())
        {
            super::projection::include_answer(&mut items, answer);
        }
        turn.opening = Opening::visible(
            segment,
            turn.byte_offset,
            turn.first_user_item_id.as_ref(),
            items.iter().map(|(_, item)| item),
        );
        turn.summary_items = items;
    }
    Ok(())
}
