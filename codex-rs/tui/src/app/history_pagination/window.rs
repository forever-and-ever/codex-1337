//! A read borrows the retained suffix. Only newly fetched items travel back to
//! the dispatcher. Turn headers align at the right edge: a page can add older
//! turns or extend any existing turn, never renumber the retained suffix.
use crate::app_server_session::HistoryPage;
use crate::app_server_session::HistoryResponse;
use codex_app_server_protocol::ThreadItem;
use codex_app_server_protocol::Turn;
use std::collections::HashSet;
use std::sync::Arc;

#[derive(Clone, Copy)]
pub(super) struct Window<'a> {
    pub(super) heads: &'a [Turn],
    pub(super) prefix: &'a [Turn],
    pub(super) tail: &'a [Turn],
}

impl<'a> Window<'a> {
    pub(super) fn items(
        self,
        index: usize,
    ) -> impl DoubleEndedIterator<Item = &'a ThreadItem> + Clone {
        let offset = self.heads.len() - index;
        [self.heads, self.prefix, self.tail]
            .into_iter()
            .filter_map(move |part| part.len().checked_sub(offset).map(|i| &part[i]))
            .flat_map(|turn| &turn.items)
    }
}

/// Only the new page may have copies of keys from the old one. Never build
/// an ID set for all historical tool results.
pub(super) fn begin(prefix: &[Turn], tail: &[Turn], response: &mut HistoryResponse) -> Vec<Turn> {
    let source = if prefix.is_empty() { tail } else { prefix };
    if let HistoryPage::Items(page) = response {
        let mut wanted = page
            .data
            .iter()
            .map(|e| (e.turn_id.as_str(), e.item.id()))
            .collect::<HashSet<_>>();
        let affected = wanted.iter().map(|&(turn, _)| turn).collect::<HashSet<_>>();
        let mut duplicates = HashSet::new();
        for turn in prefix
            .iter()
            .chain(tail)
            .filter(|t| affected.contains(t.id.as_str()))
        {
            for item in &turn.items {
                let key = (turn.id.as_str(), item.id());
                if wanted.remove(&key) {
                    duplicates.insert(key);
                }
            }
        }
        page.data
            .retain(|e| !duplicates.contains(&(e.turn_id.as_str(), e.item.id())));
    }
    source
        .iter()
        .map(|turn| Turn {
            id: turn.id.clone(),
            client_turn_id: turn.client_turn_id.clone(),
            root_turn_id: turn.root_turn_id.clone(),
            items: Vec::new(),
            items_view: turn.items_view,
            status: turn.status.clone(),
            error: turn.error.clone(),
            started_at: turn.started_at,
            completed_at: turn.completed_at,
            duration_ms: turn.duration_ms,
        })
        .collect()
}

pub(super) fn commit(target: &mut Arc<Vec<Turn>>, mut heads: Vec<Turn>) {
    for (head, previous) in heads
        .iter_mut()
        .rev()
        .zip(Arc::make_mut(target).iter_mut().rev())
    {
        if head.items.is_empty() {
            std::mem::swap(&mut head.items, &mut previous.items);
        } else {
            head.items.append(&mut previous.items);
        }
    }
    *target = Arc::new(heads);
}
