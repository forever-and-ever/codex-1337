//! File change approval replies are scoped to their requesting turn.

use super::*;
use pretty_assertions::assert_eq;

#[tokio::test]
async fn patch_approval_cancel_only_interrupts_its_requesting_turn() -> anyhow::Result<()> {
    const CALL_ID: &str = "patch";
    let (session, first, events) = make_session_and_context_with_rx().await;
    let (thread, submissions) = make_thread_for_session(
        Arc::clone(&session),
        &first,
        events.clone(),
        SessionSource::Exec,
    )
    .await;
    let thread = Arc::new(thread);
    let dispatcher = tokio::spawn(submission_loop(
        Arc::clone(&session),
        Arc::clone(&first.config),
        submissions,
    ));
    let request_patch = |turn: Arc<TurnContext>| {
        let session = Arc::clone(&session);
        tokio::spawn(async move {
            assert!(
                session
                    .spawn_task(
                        Arc::clone(&turn),
                        Vec::new(),
                        NeverEndingTask {
                            kind: TaskKind::Regular,
                            listen_to_cancellation_token: true,
                        },
                    )
                    .await
                    .is_ok()
            );
            session
                .request_patch_approval(
                    &turn,
                    CALL_ID.into(),
                    HashMap::new(),
                    /*reason*/ None,
                    /*grant_root*/ None,
                )
                .await
        })
    };
    let next_prompt = async || {
        loop {
            if let EventMsg::ApplyPatchApprovalRequest(event) =
                events.recv().await.expect("approval event").msg
            {
                break event;
            }
        }
    };
    let cancel_first = async || {
        thread
            .submit(Op::CancelPatchApproval {
                id: CALL_ID.into(),
                turn_id: first.sub_id.clone(),
            })
            .await
    };

    let first_waiter = request_patch(Arc::clone(&first));
    next_prompt().await;
    cancel_first().await?;
    assert_eq!(first_waiter.await?, ReviewDecision::Abort);
    let aborted = recv_terminal_event(&events, TerminalEventKind::TurnAborted).await;
    assert_eq!(aborted.id, first.sub_id);

    let second = session
        .new_turn_with_default_settings("next".into(), Default::default())
        .await;
    let second_waiter = request_patch(Arc::clone(&second));
    let withdrawn = next_prompt().await;
    let old_reply = thread.patch_reply(&withdrawn).await.expect("live patch");
    assert!(thread.patch_reply(&withdrawn).await.is_none());
    second_waiter.abort();
    assert!(second_waiter.await.unwrap_err().is_cancelled());
    old_reply.closed().await;

    // Reuse both the turn and call label. Neither a late approval nor a
    // replayed cancellation may consume the replacement prompt.
    let replacement = tokio::spawn({
        let session = Arc::clone(&session);
        let second = Arc::clone(&second);
        async move {
            session
                .request_patch_approval(&second, CALL_ID.into(), HashMap::new(), None, None)
                .await
        }
    });
    let event = next_prompt().await;
    let current = thread.patch_reply(&event).await.expect("replacement patch");
    cancel_first().await?;
    old_reply.send(ReviewDecision::Approved).await?;
    let denied = ReviewDecision::denied("keep the original");
    current.send(denied.clone()).await?;
    assert_eq!(replacement.await?, denied);
    assert!(
        session
            .turn_context_for_sub_id(&second.sub_id)
            .await
            .is_some()
    );
    drop(thread);
    dispatcher.await?;
    Ok(())
}
