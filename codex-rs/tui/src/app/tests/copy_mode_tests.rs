//! Exercise copy entry through the app dispatcher, including an empty transcript.

use super::*;
use pretty_assertions::assert_eq;

#[tokio::test]
async fn empty_owned_copy_reports_feedback() -> Result<()> {
    let (mut app, mut rx, _op_rx) = make_test_app_with_channels().await;
    let mut app_server = start_config_write_test_app_server(&app).await?;
    let mut tui = crate::tui::test_support::make_test_tui()?;
    let guard = Arc::new(crate::copy_input_guard::CopyInputGuard(
        app.app_event_tx.clone(),
    ));
    app.handle_event(
        &mut tui,
        &mut app_server,
        AppEvent::SelectTranscriptCopy { guard },
    )
    .await?;
    let lines = std::iter::from_fn(|| rx.try_recv().ok())
        .filter_map(|event| match event {
            AppEvent::InsertHistoryCell(cell) => Some(cell.display_lines(/*width*/ 80)),
            _ => None,
        })
        .flatten()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    insta::assert_snapshot!(lines, @"• Nothing to copy");
    Ok(())
}

#[tokio::test]
async fn reply_annotations_append_rendered_quotes_only_to_the_origin_draft() -> Result<()> {
    let (mut app, mut events, mut ops) = Box::pin(make_test_app_with_channels()).await;
    let mut server = Box::pin(start_config_write_test_app_server(&app)).await?;
    let mut tui = crate::tui::test_support::make_test_tui()?;
    tui.set_owned_screen(true)?;
    let thread = ThreadId::new();
    app.chat_widget
        .handle_thread_session(test_thread_session(thread, app.config.cwd.to_path_buf()));
    app.active_thread_id = Some(thread);
    let reply = "**Alpha** [界](https://example.test)";
    app.handle_event(
        &mut tui,
        &mut server,
        AppEvent::InsertHistoryCell(Box::new(crate::history_cell::AgentMarkdownCell::new(
            reply.to_owned(),
            app.config.cwd.as_path(),
        ))),
    )
    .await?;
    let guard = Arc::new(crate::copy_input_guard::CopyInputGuard(
        app.app_event_tx.clone(),
    ));
    app.handle_event(
        &mut tui,
        &mut server,
        AppEvent::SelectTranscriptCopy { guard },
    )
    .await?;
    app.chat_widget.insert_str("Keep my draft");
    let key = |code, modifiers| TuiEvent::Key(KeyEvent::new(code, modifiers));
    assert!(app.handle_owned_transcript_event(
        &mut tui,
        &mut server,
        &key(KeyCode::Char('a'), KeyModifiers::NONE),
    )?);
    assert!(matches!(app.overlay, Some(Overlay::ReplyReview(_))));

    for event in [
        TuiEvent::Draw,
        key(KeyCode::End, KeyModifiers::SHIFT),
        key(KeyCode::Enter, KeyModifiers::NONE),
        TuiEvent::Paste("First comment".to_owned()),
        key(KeyCode::Enter, KeyModifiers::NONE),
        key(KeyCode::Right, KeyModifiers::SHIFT),
        key(KeyCode::Enter, KeyModifiers::NONE),
        TuiEvent::Paste("Second comment".to_owned()),
        key(KeyCode::Esc, KeyModifiers::NONE),
        key(KeyCode::Esc, KeyModifiers::NONE),
        key(KeyCode::Enter, KeyModifiers::NONE),
        key(KeyCode::Esc, KeyModifiers::NONE),
        key(KeyCode::Esc, KeyModifiers::NONE),
    ] {
        app.handle_reply_review(&mut tui, &server, event)?;
    }
    // Reconnect replaces the transcript before the user finishes reviewing.
    app.reset_transcript_state_after_clear();
    assert!(matches!(app.overlay, Some(Overlay::ReplyReview(_))));
    let stage = || key(KeyCode::Enter, KeyModifiers::CONTROL);
    app.active_thread_id = Some(ThreadId::new());
    app.handle_reply_review(&mut tui, &server, stage())?;
    assert_eq!(
        app.chat_widget.composer_draft_snapshot().text,
        "Keep my draft"
    );
    assert!(matches!(app.overlay, Some(Overlay::ReplyReview(_))));

    app.active_thread_id = Some(thread);
    app.handle_reply_review(&mut tui, &server, stage())?;
    assert!(app.overlay.is_none());
    assert_eq!(
        app.chat_widget.composer_draft_snapshot().text,
        "Keep my draft\n\n> A\n\nSecond comment\n\n> Alpha 界\n\nFirst comment",
    );
    assert!(
        std::iter::from_fn(|| events.try_recv().ok()).all(|event| !matches!(
            event,
            AppEvent::PlanReview(_) | AppEvent::SubmitThreadOp { .. }
        ))
    );
    assert!(ops.try_recv().is_err());
    server.shutdown().await?;
    Ok(())
}
