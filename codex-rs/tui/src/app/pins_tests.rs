use super::App;
use super::Event;
use super::Read;
use crate::app::owned_transcript::tests::attach_thread;
use crate::app::tests::make_test_app_with_channels;
use crate::app_event::AppEvent;
use crate::pager_overlay::Overlay;
use codex_app_server_protocol::ThreadPinsUpdatedNotification;
use codex_protocol::ThreadId;
use codex_protocol::pins::PinBoard;
use color_eyre::eyre::Result;
use color_eyre::eyre::eyre;
use uuid::Uuid;

fn pending(app: &App) -> Result<Uuid> {
    match app.pins.as_ref().map(|feed| &feed.read) {
        Some(Read::Pending { id, .. }) => Ok(*id),
        _ => Err(eyre!("expected a snapshot request")),
    }
}

#[tokio::test]
async fn late_snapshot_cannot_resurrect_pins_after_switching_away_and_back() -> Result<()> {
    let (mut app, mut events, _ops) = make_test_app_with_channels().await;
    let server = Box::pin(crate::start_embedded_app_server_for_picker(&app.config)).await?;
    app.agents_overview_backend_changed(app.agents_overview_owner(), server.backend_id());
    let mut tui = crate::tui::test_support::make_test_tui()?;
    let first = ThreadId::new();
    attach_thread(&mut app, first);
    app.sync_pin_focus(&server, &mut tui);
    let initial = pending(&app)?;
    app.sync_pin_focus(&server, &mut tui);
    assert_eq!(pending(&app)?, initial, "no read per frame");
    let mut board = PinBoard::default();
    board
        .set("review", "Inspect [the panel](https://example.org/pins)")
        .map_err(|e| eyre!(e))?;
    let initial_board = board.clone();
    let update = |board| ThreadPinsUpdatedNotification {
        thread_id: first.to_string(),
        board,
    };
    app.receive_pin_update(&server, &update(board.clone()));
    assert_eq!(app.visible_pin_board(), Some(&board));
    app.handle_pin_event(&mut tui, &server, Event::Open)?;
    let Some(Overlay::Pins(view)) = &mut app.overlay else {
        return Err(eyre!("missing pin board"));
    };
    view.handle_event(&mut tui, crate::tui::TuiEvent::Draw)?;
    let buf = tui.terminal.previous_buffer();
    let point = buf
        .area
        .positions()
        .find(|p| crate::app::link_hover::painted_web_link(buf, *p).is_some())
        .ok_or_else(|| eyre!("web link not painted in full pin board"))?;
    assert!(app.handle_pin_click(
        &tui,
        crossterm::event::MouseEvent {
            column: point.x,
            row: point.y,
            kind: crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
            modifiers: crossterm::event::KeyModifiers::NONE,
        }
    ));
    assert!(std::iter::from_fn(|| events.try_recv().ok()).any(|event|
        matches!(event, AppEvent::OpenUrlInBrowser { url } if url == "https://example.org/pins")
    ));

    attach_thread(&mut app, ThreadId::new());
    assert!(app.visible_pin_board().is_none());
    app.sync_pin_focus(&server, &mut tui);
    assert!(app.overlay.is_none());
    app.receive_pin_update(&server, &update(board.clone()));
    assert!(app.visible_pin_board().is_none());
    attach_thread(&mut app, first);
    app.sync_pin_focus(&server, &mut tui);
    let current = pending(&app)?;
    app.handle_pin_event(
        &mut tui,
        &server,
        Event::Snapshot(initial, Ok(initial_board.clone())),
    )?;
    assert!(app.visible_pin_board().is_none());

    board.set("review", "").map_err(|e| eyre!(e))?;
    app.receive_pin_update(&server, &update(board.clone()));
    app.handle_pin_event(
        &mut tui,
        &server,
        Event::Snapshot(current, Ok(initial_board.clone())),
    )?;
    let mut invalid = initial_board;
    invalid.revision = 500;
    invalid.pins[0].text = "\x1b[2J".into();
    app.receive_pin_update(&server, &update(invalid));
    assert_eq!(app.visible_pin_board(), Some(&board));
    Ok(())
}
