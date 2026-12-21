//! Human-only source aliases and prompt-relative context placement.
use crate::history_cell::ArrivalCell;
use crate::history_cell::HistoryCell;
use crate::history_cell::HistoryTimestamp;
use crate::history_cell::UserHistoryCell;
use codex_app_server_protocol::ThreadItemEntry;
use codex_app_server_protocol::ThreadItemPayload;
use codex_protocol::step_admission::ArrivalSide;
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct UserPromptIdentity {
    pub(crate) anchor: Option<PromptAnchor>,
    pub(crate) client_id: Option<String>,
    pub(crate) source_response_item_id: Option<codex_protocol::ResponseItemId>,
}

/// The server's visible user item within its stable turn.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PromptAnchor {
    pub(crate) turn_id: String,
    pub(crate) item_id: String,
}

impl UserPromptIdentity {
    pub(crate) fn recovery(&self, client_id: &str) -> crate::chatwidget::delivery::Recovery {
        crate::chatwidget::delivery::reconcile(
            client_id,
            self.client_id.as_deref(),
            self.anchor.is_some() || self.source_response_item_id.is_some(),
        )
    }

    pub(crate) fn optimistic(client_id: Option<&str>) -> Self {
        Self {
            client_id: client_id.map(str::to_owned),
            ..Self::default()
        }
    }

    /// Legacy echoes can lack both a committed anchor and a client receipt.
    pub(crate) fn same_prompt(&self, other: &Self) -> Option<bool> {
        self.anchor
            .as_ref()
            .zip(other.anchor.as_ref())
            .map(|(left, right)| left == right)
            .or_else(|| {
                self.client_id
                    .as_ref()
                    .zip(other.client_id.as_ref())
                    .map(|(left, right)| left == right)
            })
    }

    pub(crate) fn from_item(
        turn_id: Option<&str>,
        item_id: &str,
        client_id: Option<String>,
        source_response_item_id: Option<codex_protocol::ResponseItemId>,
    ) -> Self {
        Self {
            anchor: turn_id.map(|turn_id| PromptAnchor {
                turn_id: turn_id.to_owned(),
                item_id: item_id.to_owned(),
            }),
            client_id,
            source_response_item_id,
        }
    }
}

impl UserHistoryCell {
    pub(crate) fn prompt_anchor(&self) -> Option<&PromptAnchor> {
        self.prompt_identity.anchor.as_ref()
    }
}

/// Admission clocks retained from history-page envelopes, never inferred from turn times.
#[derive(Clone, Debug, Default)]
pub(crate) struct UserPromptClocks(HashMap<PromptAnchor, HistoryTimestamp>);

impl UserPromptClocks {
    pub(crate) fn record(&mut self, entry: &ThreadItemEntry) {
        let ThreadItemPayload::UserMessage { id, .. } = &entry.item.payload else {
            return;
        };
        let timestamp = entry
            .item
            .completed_at_ms
            .and_then(HistoryTimestamp::from_millis)
            .or_else(|| {
                entry
                    .item
                    .started_at_ms
                    .and_then(HistoryTimestamp::from_millis)
            });
        if let Some(timestamp) = timestamp {
            self.0.insert(
                PromptAnchor {
                    turn_id: entry.turn_id.clone(),
                    item_id: id.clone(),
                },
                timestamp,
            );
        }
    }

    pub(crate) fn stamped(&self, cell: &dyn HistoryCell) -> Option<UserHistoryCell> {
        let user = cell.as_any().downcast_ref::<UserHistoryCell>()?;
        if user.timestamp.is_some() {
            return None;
        }
        let timestamp = *self.0.get(user.prompt_anchor()?)?;
        let mut user = user.clone();
        user.timestamp = Some(timestamp);
        Some(user)
    }

    /// Stamp only fresh projections, before they enter the immutable transcript.
    pub(crate) fn stamp(&self, cells: &mut [Arc<dyn HistoryCell>]) {
        for cell in cells {
            if let Some(user) = self.stamped(cell.as_ref()) {
                *cell = Arc::new(user);
            }
        }
    }
}

#[derive(Default)]
struct Interval {
    arrivals: Vec<(usize, Arc<dyn HistoryCell>)>,
    cursor: usize,
}

pub(crate) fn reordered(cells: &[Arc<dyn HistoryCell>]) -> Option<Vec<Arc<dyn HistoryCell>>> {
    let mut arrivals = cells
        .iter()
        .enumerate()
        .filter_map(|(index, cell)| {
            cell.as_any()
                .downcast_ref::<ArrivalCell>()
                .and_then(ArrivalCell::placement)
                .map(|placement| (index, placement))
        })
        .peekable();
    arrivals.peek()?;
    let users = cells
        .iter()
        .enumerate()
        .filter_map(|(index, cell)| {
            cell.as_any()
                .downcast_ref::<UserHistoryCell>()
                .map(|user| (index, &user.prompt_identity))
        })
        .collect::<Vec<_>>();
    let source_users = users
        .iter()
        .enumerate()
        .filter_map(|(position, (_, user))| {
            user.source_response_item_id
                .as_deref()
                .map(|id| (id, position))
        })
        .collect::<BTreeMap<_, _>>();
    let mut intervals = BTreeMap::<Option<usize>, Interval>::new();
    let mut membership = BTreeMap::new();
    let mut unresolved = std::collections::BTreeSet::new();
    for (index, placement) in arrivals {
        let cell = &cells[index];
        let Some(&anchor) = source_users.get(placement.user_response_item_id.as_str()) else {
            unresolved.insert(index);
            continue;
        };
        let (left, right) = match placement.side {
            ArrivalSide::Before => (
                anchor.checked_sub(1).map(|index| users[index].0),
                Some(users[anchor].0),
            ),
            ArrivalSide::After => (
                Some(users[anchor].0),
                users.get(anchor + 1).map(|(index, _)| *index),
            ),
        };
        intervals
            .entry(right)
            .or_default()
            .arrivals
            .push((index, Arc::clone(cell)));
        let stationary =
            left.is_none_or(|left| index > left) && right.is_none_or(|right| index < right);
        membership.insert(index, (right, stationary));
    }
    // Do not cross an unresolved source anchor: a partial page could otherwise
    // reverse peers before their common user interval becomes known. Block the
    // whole cohort, including cohorts which would cross one already held back.
    loop {
        let blocked = intervals
            .iter()
            .filter_map(|(right, interval)| {
                // These are exactly the slots used below: retained peer slots,
                // then the remaining peers immediately before the right user.
                let slots = interval
                    .arrivals
                    .iter()
                    .filter(|(index, _)| membership[index].1)
                    .map(|(index, _)| *index)
                    .chain(std::iter::repeat(right.unwrap_or(cells.len())));
                interval
                    .arrivals
                    .iter()
                    .zip(slots)
                    .any(|((index, _), destination)| {
                        unresolved
                            .range((*index).min(destination)..=(*index).max(destination))
                            .next()
                            .is_some()
                    })
                    .then_some(*right)
            })
            .collect::<Vec<_>>();
        if blocked.is_empty() {
            break;
        }
        for right in blocked {
            let Some(interval) = intervals.remove(&right) else {
                unreachable!("blocked keys were collected from distinct live intervals");
            };
            unresolved.extend(interval.arrivals.into_iter().map(|(index, _)| index));
        }
    }
    if intervals.is_empty() {
        return None;
    }
    membership.retain(|_, (right, _)| intervals.contains_key(right));
    // Admission emits peers in source order. Keep that persisted order across
    // batches; sampled indices are not comparable after a history replacement.
    let mut ordered = Vec::with_capacity(cells.len());
    for (index, cell) in cells.iter().enumerate() {
        if let Some(interval) = intervals.get_mut(&Some(index)) {
            ordered.extend(
                interval.arrivals[interval.cursor..]
                    .iter()
                    .map(|(_, cell)| Arc::clone(cell)),
            );
            interval.cursor = interval.arrivals.len();
        }
        if let Some((right, stationary)) = membership.get(&index) {
            if *stationary {
                let Some(interval) = intervals.get_mut(right) else {
                    unreachable!("membership retains only live intervals");
                };
                ordered.push(Arc::clone(&interval.arrivals[interval.cursor].1));
                interval.cursor += 1;
            }
        } else {
            ordered.push(Arc::clone(cell));
        }
    }
    if let Some(interval) = intervals.get(&None) {
        ordered.extend(
            interval.arrivals[interval.cursor..]
                .iter()
                .map(|(_, cell)| Arc::clone(cell)),
        );
    }
    Some(ordered)
}

pub(crate) fn normalize(cells: &mut Vec<Arc<dyn HistoryCell>>) {
    if let Some(ordered) = reordered(cells) {
        *cells = ordered;
    }
}
