use codex_app_server_protocol::JSONRPCErrorError;
use codex_app_server_protocol::SortDirection;
use codex_app_server_protocol::ThreadBranchesPageParams;
use codex_app_server_protocol::ThreadBranchesPageResponse;
use codex_app_server_protocol::ThreadItemPayload;
use codex_app_server_protocol::ThreadTurnsListResponse;
use codex_app_server_protocol::Turn;
use codex_app_server_protocol::TurnItemsView;
use codex_app_server_protocol::TurnStatus;
use codex_protocol::ThreadId;
use codex_thread_store::ListTurnsParams;
use codex_thread_store::RewindBranchId;
use codex_thread_store::RewindThreadStore;
use codex_thread_store::SortDirection as StoreSortDirection;
use codex_thread_store::StoredTurnItemsView;
use codex_thread_store::ThreadStoreError;

use super::ThreadRequestProcessor;
use super::internal_error;
use super::invalid_request;
use super::stored_turn_to_api_turn;
use super::thread_turns_page_size;
use super::unsupported_thread_store_operation;

impl ThreadRequestProcessor {
    pub(crate) async fn thread_branches_page(
        &self,
        params: ThreadBranchesPageParams,
    ) -> Result<ThreadBranchesPageResponse, JSONRPCErrorError> {
        let ThreadBranchesPageParams {
            thread_id,
            leaf_id,
            anchor_turn_id,
            cursor,
            sort_direction,
            limit,
        } = params;
        let thread_id = ThreadId::from_string(&thread_id)
            .map_err(|err| invalid_request(format!("invalid thread id: {err}")))?;
        let leaf = RewindBranchId(
            ThreadId::from_string(&leaf_id)
                .map_err(|err| invalid_request(format!("invalid branch leaf id: {err}")))?,
        );
        let direction = sort_direction.unwrap_or_else(|| {
            if anchor_turn_id.is_some() {
                SortDirection::Asc
            } else {
                SortDirection::Desc
            }
        });
        let sort_direction = match direction {
            SortDirection::Asc => StoreSortDirection::Asc,
            SortDirection::Desc => StoreSortDirection::Desc,
        };
        let params = ListTurnsParams {
            thread_id,
            include_archived: true,
            cursor,
            page_size: thread_turns_page_size(limit),
            sort_direction,
            items_view: StoredTurnItemsView::Summary,
        };
        let first = self
            .thread_store
            .list_branch_turns(params.clone(), leaf, anchor_turn_id.clone())
            .await;
        let page = match first {
            // A fresh window can retry at a new revision; a continuation cannot.
            Err(ThreadStoreError::Conflict { .. }) if params.cursor.is_none() => {
                self.thread_store
                    .list_branch_turns(params, leaf, anchor_turn_id)
                    .await
            }
            result => result,
        }
        .map_err(branch_page_error)?;
        let mut data = page
            .turns
            .into_iter()
            .map(|turn| stored_turn_to_api_turn(turn, TurnItemsView::Summary))
            .collect::<Vec<_>>();
        let older_cursor = match direction {
            SortDirection::Asc => page.backwards_cursor.as_deref(),
            SortDirection::Desc => {
                data.reverse();
                page.next_cursor.as_deref()
            }
        };
        // Only a duplicate interrupted row can need a review boundary outside this page.
        let follows_review = if data.first().is_some_and(nested_review_candidate)
            && let Some(cursor) = older_cursor
        {
            let previous = self
                .thread_store
                .list_branch_turns(
                    ListTurnsParams {
                        thread_id,
                        include_archived: true,
                        cursor: Some(cursor.to_string()),
                        page_size: 1,
                        sort_direction: StoreSortDirection::Desc,
                        items_view: StoredTurnItemsView::Summary,
                    },
                    leaf,
                    /*anchor_turn_id*/ None,
                )
                .await
                .map_err(branch_page_error)?;
            previous.turns.into_iter().next().is_some_and(|turn| {
                completed_inline_review(&stored_turn_to_api_turn(turn, TurnItemsView::Summary))
            })
        } else {
            false
        };
        hide_nested_review_prompts(&mut data, follows_review);
        if direction == SortDirection::Desc {
            data.reverse();
        }
        let mut editable = page.editable_prompts;
        for turn in &data {
            if editable.get(&turn.id).is_some_and(|id| {
                !turn.item_payloads().any(|item| {
                    matches!(item,
                ThreadItemPayload::UserMessage {id: shown, ..} if shown == id)
                })
            }) {
                editable.remove(&turn.id);
            }
        }
        Ok(ThreadBranchesPageResponse {
            page: ThreadTurnsListResponse {
                items_revision: None,
                data: data.into_iter().map(Into::into).collect(),
                next_cursor: page.next_cursor,
                backwards_cursor: page.backwards_cursor,
            },
            editable_prompts: Some(editable),
        })
    }
}

fn nested_review_candidate(turn: &Turn) -> bool {
    if turn.status != TurnStatus::Interrupted || turn.completed_at.is_some() {
        return false;
    }
    let mut prompts = turn.item_payloads().filter_map(|item| match item {
        ThreadItemPayload::UserMessage { content, .. } => Some(content),
        _ => None,
    });
    matches!(
        (prompts.next(), prompts.next(), prompts.next()),
        (Some(first), Some(second), None) if first == second
    )
}

fn completed_inline_review(turn: &Turn) -> bool {
    turn.status == TurnStatus::Completed
        && turn
            .item_payloads()
            .any(|item| matches!(item, ThreadItemPayload::EnteredReviewMode { .. }))
        && turn
            .item_payloads()
            .any(|item| matches!(item, ThreadItemPayload::ExitedReviewMode { .. }))
}

fn hide_nested_review_prompts(turns: &mut [Turn], mut follows_review: bool) {
    for turn in turns {
        if follows_review && nested_review_candidate(turn) {
            turn.items
                .retain(|item| !matches!(item.payload, ThreadItemPayload::UserMessage { .. }));
        }
        follows_review = completed_inline_review(turn);
    }
}

fn branch_page_error(err: ThreadStoreError) -> JSONRPCErrorError {
    match err {
        ThreadStoreError::InvalidRequest { message } | ThreadStoreError::Conflict { message } => {
            invalid_request(message)
        }
        ThreadStoreError::ThreadNotFound { thread_id } => {
            invalid_request(format!("no rollout found for thread id {thread_id}"))
        }
        ThreadStoreError::Unsupported { operation } => {
            unsupported_thread_store_operation(operation)
        }
        err => internal_error(format!("failed to read branch history: {err}")),
    }
}
