//! Seat terminal metadata on the page owning its source-turn boundary.

use crate::app_server_session::HistoryItem;
#[cfg(test)]
use codex_app_server_protocol::Turn;
use codex_app_server_protocol::TurnItemsView;
use codex_app_server_protocol::TurnStatus;
use std::collections::HashMap;
use std::ops::Range;

#[cfg(test)]
pub(super) fn group_turn_items(
    items: &[HistoryItem],
    turns: &[Turn],
) -> Vec<(Range<usize>, Option<usize>)> {
    group_window(
        items,
        super::window::Window {
            heads: turns,
            prefix: &[],
            tail: &[],
        },
    )
}

pub(super) fn group_window(
    items: &[HistoryItem],
    window: super::window::Window<'_>,
) -> Vec<(Range<usize>, Option<usize>)> {
    let turns = window.heads;
    let offsets: HashMap<_, _> = items
        .iter()
        .enumerate()
        .map(|(index, item)| (item.key(), index + 1))
        .collect();
    let first = turns.iter().enumerate().find_map(|(i, turn)| {
        window
            .items(i)
            .next()
            .map(|item| (turn.id.as_str(), item.id()))
    });
    let mut end = first
        .filter(|item| offsets.get(item) == Some(&1))
        .map(|_| 0);
    let mut start = 0;
    let mut groups = Vec::new();
    for (index, turn) in turns.iter().enumerate() {
        if let Some(last) = window.items(index).next_back() {
            end = offsets.get(&(turn.id.as_str(), last.id())).copied();
        } else if turn.status != TurnStatus::Failed
            && (turn.status != TurnStatus::Interrupted
                || turn.items_view == TurnItemsView::NotLoaded)
        {
            // An unloaded interruption has no admitted boundary of its own.
            continue;
        }
        if let Some(end) = end.filter(|end| *end >= start) {
            groups.push((start..end, Some(index)));
            start = end;
        }
    }
    if start < items.len() {
        groups.push((start..items.len(), None));
    }
    groups
}

#[cfg(test)]
#[path = "history_completion_tests.rs"]
mod tests;
