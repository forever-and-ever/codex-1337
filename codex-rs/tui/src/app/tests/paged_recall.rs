//! A delayed page must not rewind a newer edit or move the viewport.

use super::pagination_completion_tests::completed_history_app;
use super::session_lifecycle_requests::start_recording_app_server;
use super::*;
use crate::app_server_session::HISTORY_ITEM_PAGE_LIMIT;
use crate::pager_overlay::TranscriptHistoryState;
use pretty_assertions::assert_eq;

#[tokio::test]
async fn up_pages_past_equal_prompts_but_never_overwrites_an_edit() -> Result<()> {
    let mut prompts = vec!["Middle"; HISTORY_ITEM_PAGE_LIMIT as usize + 5];
    prompts[0] = "First";
    prompts.push("Last");
    let (mut app, _home, thread_id) = completed_history_app(&prompts).await?;
    let (mut server, _requests, proxy) =
        Box::pin(start_recording_app_server(&app.config, None, None)).await?;
    let started = server
        .resume_thread(
            &app.local_settings,
            app.config.clone(),
            thread_id,
            crate::app_server_session::ResumeModelSettings::RestoreFromThread,
        )
        .await?;
    app.enqueue_primary_thread_session(started.session, started.turns)
        .await?;
    app.scrollback_has_older_history = server.has_older_history(thread_id);
    app.transcript_view.history = TranscriptHistoryState::Partial;
    let (tx, mut events) = unbounded_channel();
    app.app_event_tx = AppEventSender::new(tx);
    let mut tui = tui::test_support::make_test_tui()?;
    tui.set_owned_screen(true)?;
    let key = |code| TuiEvent::Key(KeyEvent::from(code));
    for _ in 0..2 {
        Box::pin(app.handle_tui_event(&mut tui, &mut server, key(KeyCode::Up))).await?;
        assert_eq!(app.chat_widget.composer_text_with_pending(), "Last prompt");
    }
    assert!(server.has_pending_older_history_page(thread_id));
    Box::pin(app.handle_tui_event(&mut tui, &mut server, TuiEvent::Paste("!".into()))).await?;
    for (next, expected) in [
        (None, "Last prompt!"),
        (Some(KeyCode::Backspace), "Last prompt"),
        (Some(KeyCode::Up), "Middle prompt"),
        (Some(KeyCode::Up), "First prompt"),
        (Some(KeyCode::Down), "Middle prompt"),
        (Some(KeyCode::Down), "Last prompt"),
        (Some(KeyCode::Down), ""),
    ] {
        if let Some(code) = next {
            Box::pin(app.handle_tui_event(&mut tui, &mut server, key(code))).await?;
        }
        while server.has_pending_older_history_page(thread_id) {
            let event = time::timeout(Duration::from_secs(5), events.recv())
                .await?
                .expect("page response");
            Box::pin(app.handle_event(&mut tui, &mut server, event)).await?;
        }
        assert_eq!(app.chat_widget.composer_text_with_pending(), expected);
        assert!(app.transcript_view.is_following());
    }
    tui.set_owned_screen(false)?;
    server.shutdown().await?;
    proxy.await??;
    Ok(())
}
