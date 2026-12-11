//! The live model request, not merely the rendered page, must follow a checked-out branch.

use super::DEFAULT_READ_TIMEOUT;
use super::initialize_experimental;
use anyhow::Result;
use app_test_support::TestAppServer;
use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::RequestId;
use codex_app_server_protocol::SortDirection;
use codex_app_server_protocol::ThreadBranchAction;
use codex_app_server_protocol::ThreadBranchHead;
use codex_app_server_protocol::ThreadBranchesCheckoutParams;
use codex_app_server_protocol::ThreadBranchesPageParams;
use codex_app_server_protocol::ThreadBranchesReadParams;
use codex_app_server_protocol::ThreadBranchesReadResponse;
use codex_app_server_protocol::ThreadRevertResponse;
use codex_app_server_protocol::ThreadTurnsListResponse;
use codex_app_server_protocol::TurnStartParams;
use codex_app_server_protocol::TurnStatus;
use codex_app_server_protocol::UserInput;
use core_test_support::responses;
use pretty_assertions::assert_eq;
use tokio::time::timeout;

async fn tree(mcp: &mut TestAppServer, thread_id: &str) -> Result<ThreadBranchesReadResponse> {
    mcp.request(|request_id| ClientRequest::ThreadBranchesRead {
        request_id,
        params: ThreadBranchesReadParams {
            thread_id: thread_id.into(),
            leaf_id: None,
        },
    })
    .await
}

async fn switch(
    mcp: &mut TestAppServer,
    thread_id: &str,
    expected: ThreadBranchHead,
    leaf: &str,
    action: ThreadBranchAction,
) -> Result<ThreadRevertResponse> {
    mcp.request(|request_id| ClientRequest::ThreadBranchesCheckout {
        request_id,
        params: ThreadBranchesCheckoutParams {
            thread_id: thread_id.into(),
            expected,
            leaf_id: leaf.into(),
            action,
        },
    })
    .await
}

async fn switch_error(
    mcp: &mut TestAppServer,
    thread_id: &str,
    expected: ThreadBranchHead,
    leaf: &str,
    action: ThreadBranchAction,
) -> Result<String> {
    let request = mcp
        .send_raw_request(
            "thread/branches/checkout",
            Some(serde_json::to_value(ThreadBranchesCheckoutParams {
                thread_id: thread_id.into(),
                expected,
                leaf_id: leaf.into(),
                action,
            })?),
        )
        .await?;
    let error = timeout(
        DEFAULT_READ_TIMEOUT,
        mcp.read_stream_until_error_message(RequestId::Integer(request)),
    )
    .await??;
    Ok(error.error.message)
}

async fn say(mcp: &mut TestAppServer, thread_id: &str, text: &str) -> Result<String> {
    let completed = mcp
        .start_turn_and_wait_for_completion(TurnStartParams {
            thread_id: thread_id.into(),
            // Use the interactive TUI's trigger, not the implicit API default.
            turn_trigger: Some("user".into()),
            input: vec![UserInput::Text {
                text: text.into(),
                text_elements: Vec::new(),
            }],
            ..Default::default()
        })
        .await?;
    assert_eq!(completed.turn.status, TurnStatus::Completed);
    Ok(completed.turn.id)
}

pub(super) async fn check_checkout(
    mcp: &mut TestAppServer,
    thread_id: &str,
    responses: &responses::ResponseMock,
    home: &std::path::Path,
) -> Result<()> {
    let a = say(mcp, thread_id, "branch-A-original").await?;
    let original = tree(mcp, thread_id).await?;
    let opening: ThreadTurnsListResponse = mcp
        .request(|request_id| ClientRequest::ThreadBranchesPage {
            request_id,
            params: ThreadBranchesPageParams {
                thread_id: thread_id.into(),
                leaf_id: original.leaf_id.clone(),
                anchor_turn_id: Some(a.clone()),
                cursor: None,
                sort_direction: Some(SortDirection::Asc),
                limit: Some(1),
            },
        })
        .await?;
    let user_item = opening.data[0]
        .turn
        .items
        .iter()
        .find(|i| {
            matches!(
                i.payload,
                codex_app_server_protocol::ThreadItemPayload::UserMessage { .. }
            )
        })
        .expect("exact opening user item");
    let wrong_item = switch_error(
        mcp,
        thread_id,
        original.live.clone(),
        &original.leaf_id,
        ThreadBranchAction::Edit {
            before_turn_id: a.clone(),
            before_item_id: "not-the-selected-prompt".into(),
        },
    )
    .await?;
    assert!(
        wrong_item.contains("not the visible opening user prompt"),
        "{wrong_item}"
    );
    assert_eq!(tree(mcp, thread_id).await?.live, original.live);
    switch(
        mcp,
        thread_id,
        original.live.clone(),
        &original.leaf_id,
        ThreadBranchAction::Edit {
            before_turn_id: a.clone(),
            before_item_id: user_item.id().to_owned(),
        },
    )
    .await?;
    let pending = tree(mcp, thread_id).await?;
    assert_eq!(pending.latest_leaf_id, original.leaf_id);
    assert!(!pending.splits.iter().any(|split| split.turn_id == a));

    let b = say(mcp, thread_id, "branch-B-alternative").await?;
    let edited = tree(mcp, thread_id).await?;
    let split = edited
        .splits
        .iter()
        .find(|s| s.turn_id == b)
        .expect("replacement is badged");
    assert_eq!(
        split
            .alternatives
            .iter()
            .map(|v| v.turn_id.as_str())
            .collect::<Vec<_>>(),
        [a.as_str(), b.as_str()]
    );
    assert_eq!(edited.latest_leaf_id, edited.leaf_id);
    let n = responses.requests().len();
    let page: ThreadTurnsListResponse = mcp
        .request(|request_id| ClientRequest::ThreadBranchesPage {
            request_id,
            params: ThreadBranchesPageParams {
                thread_id: thread_id.into(),
                leaf_id: original.leaf_id.clone(),
                anchor_turn_id: Some(a.clone()),
                cursor: None,
                sort_direction: Some(SortDirection::Asc),
                limit: Some(1),
            },
        })
        .await?;
    assert_eq!(page.data.first().map(|t| &t.turn.id), Some(&a));
    assert!(serde_json::to_string(&page.data)?.contains("branch-A-original"));
    assert_eq!(tree(mcp, thread_id).await?.live, edited.live);

    switch(
        mcp,
        thread_id,
        edited.live.clone(),
        &original.leaf_id,
        ThreadBranchAction::Checkout,
    )
    .await?;
    let restored = tree(mcp, thread_id).await?;
    assert_eq!(restored.leaf_id, original.leaf_id);
    assert_eq!(restored.latest_leaf_id, edited.leaf_id);
    assert_eq!(responses.requests().len(), n);
    let stale = switch_error(
        mcp,
        thread_id,
        edited.live,
        &edited.leaf_id,
        ThreadBranchAction::Checkout,
    )
    .await?;
    assert!(stale.contains("changed"), "{stale}");
    say(mcp, thread_id, "continue-selected-A").await?;
    let input = responses
        .last_request()
        .expect("continued model call")
        .body_json()["input"]
        .to_string();
    assert!(
        input.contains("branch-A-original") && input.contains("continue-selected-A"),
        "{input}"
    );
    assert!(!input.contains("branch-B-alternative"), "{input}");
    assert!(
        !input.contains("direct_user_turn"),
        "rollout provenance leaked into model input"
    );
    let continued = tree(mcp, thread_id).await?;
    assert_eq!(continued.latest_leaf_id, original.leaf_id);
    assert_eq!(
        continued
            .splits
            .iter()
            .find(|s| s.turn_id == a)
            .expect("original is badged")
            .alternatives
            .len(),
        2
    );
    switch(
        mcp,
        thread_id,
        continued.live,
        &edited.leaf_id,
        ThreadBranchAction::Checkout,
    )
    .await?;
    let before_reopen = tree(mcp, thread_id).await?;
    assert_eq!(before_reopen.leaf_id, edited.leaf_id);
    assert_eq!(before_reopen.latest_leaf_id, original.leaf_id);
    assert!(mcp.shutdown_gracefully().await?.success());

    let mut fresh = TestAppServer::builder()
        .with_codex_home(home)
        .build()
        .await?;
    initialize_experimental(&mut fresh).await?;
    let reopened = tree(&mut fresh, thread_id).await?;
    assert_eq!(reopened.live, before_reopen.live);
    assert_eq!(reopened.latest_leaf_id, before_reopen.latest_leaf_id);
    assert_eq!(reopened.leaf_id, before_reopen.leaf_id);
    assert_eq!(reopened.splits, before_reopen.splits);
    // Deleting just the selected lineage would leave the user's alternate prompts on disk.
    let owner = codex_protocol::ThreadId::from_string(thread_id)?;
    let ids = |index: &codex_rollout::RolloutDeletionIndex| {
        index
            .rollouts_for_thread(owner)
            .map(|(id, _)| id)
            .collect::<std::collections::HashSet<_>>()
    };
    let original_files = ids(&codex_rollout::RolloutDeletionIndex::scan(home).await?);
    assert!(original_files.len() >= 2);
    let _: codex_app_server_protocol::ThreadArchiveResponse = fresh
        .request(|request_id| ClientRequest::ThreadArchive {
            request_id,
            params: codex_app_server_protocol::ThreadArchiveParams {
                thread_id: thread_id.into(),
            },
        })
        .await?;
    let archived = codex_rollout::RolloutDeletionIndex::scan(home).await?;
    assert_eq!(ids(&archived), original_files);
    assert!(
        archived
            .rollouts_for_thread(owner)
            .all(|(_, path)| path.starts_with(home.join("archived_sessions")))
    );
    let _: codex_app_server_protocol::ThreadUnarchiveResponse = fresh
        .request(|request_id| ClientRequest::ThreadUnarchive {
            request_id,
            params: codex_app_server_protocol::ThreadUnarchiveParams {
                thread_id: thread_id.into(),
            },
        })
        .await?;
    let alternative: ThreadBranchesReadResponse = fresh
        .request(|request_id| ClientRequest::ThreadBranchesRead {
            request_id,
            params: ThreadBranchesReadParams {
                thread_id: thread_id.into(),
                leaf_id: Some(edited.leaf_id),
            },
        })
        .await?;
    assert!(alternative.splits.iter().any(|s| s.turn_id == b));
    let _: codex_app_server_protocol::ThreadDeleteResponse = fresh
        .request(|request_id| ClientRequest::ThreadDelete {
            request_id,
            params: codex_app_server_protocol::ThreadDeleteParams {
                thread_id: thread_id.into(),
                saved_side_chat_ids: None,
            },
        })
        .await?;
    assert!(ids(&codex_rollout::RolloutDeletionIndex::scan(home).await?).is_empty());
    Ok(())
}
