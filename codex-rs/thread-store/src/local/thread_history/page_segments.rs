//! Seeks a history cursor and supplies the pager with each segment and its newer overrides.

use super::super::rollout_lineage::LineageWalk;
use super::super::rollout_lineage::RolloutLineageSegment;
use super::read::HistoryCursor;
use super::read::invalid_cursor;
use crate::SortDirection;
use crate::ThreadStoreResult;
use codex_protocol::ThreadId;

pub(super) struct PageSegments<'a, 'store> {
    lineage: &'a mut LineageWalk<'store>,
    pub leaf_id: ThreadId,
    step: isize,
    next_depth: Option<usize>,
    cursor: Option<HistoryCursor>,
}

pub(super) struct PageSegment<'a> {
    pub segment: &'a RolloutLineageSegment,
    pub newer: &'a [RolloutLineageSegment],
    pub cursor: Option<HistoryCursor>,
}

impl<'a, 'store> PageSegments<'a, 'store> {
    pub(super) async fn from_cursor(
        lineage: &'a mut LineageWalk<'store>,
        direction: SortDirection,
        cursor: Option<HistoryCursor>,
    ) -> ThreadStoreResult<Self> {
        let leaf_id = lineage.history_leaf_id().await?;
        if cursor
            .as_ref()
            .is_some_and(|cursor| cursor.leaf_id != leaf_id)
        {
            return Err(invalid_cursor(
                "position belongs to a different rollout leaf",
            ));
        }
        // A cursor requires only the anchor segment and newer segments, irrespective of order.
        // A first ascending page without a cursor instead needs the oldest segment.
        let next_depth = if let Some(cursor) = &cursor {
            let mut depth = 0;
            loop {
                let (segment, _) = lineage
                    .at_depth(depth)
                    .await?
                    .ok_or_else(|| invalid_cursor("position outside thread lineage"))?;
                if segment.contains(cursor.rollout_ordinal) {
                    break Some(depth);
                }
                depth += 1;
            }
        } else {
            match direction {
                SortDirection::Asc => lineage.resolve_all().await?.len().checked_sub(1),
                SortDirection::Desc => Some(0),
            }
        };
        let step = match direction {
            SortDirection::Asc => -1,
            SortDirection::Desc => 1,
        };
        Ok(Self {
            lineage,
            leaf_id,
            step,
            next_depth,
            cursor,
        })
    }

    pub(super) async fn next(&mut self) -> ThreadStoreResult<Option<PageSegment<'_>>> {
        let Some(depth) = self.next_depth else {
            return Ok(None);
        };
        let segment = self.lineage.at_depth(depth).await?;
        self.next_depth = depth.checked_add_signed(self.step);
        Ok(segment.map(|(segment, newer)| PageSegment {
            segment,
            newer,
            cursor: self.cursor.take(),
        }))
    }
}
