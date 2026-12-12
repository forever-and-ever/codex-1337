use super::make_test_app_with_channels;
use super::start_config_write_test_app_server;
use super::test_thread_session;
use crate::app_event::AppEvent;
use crate::plan_review::Event;
use crate::plan_review::ReviewNote;
use crate::tui::test_support::make_test_tui;
use codex_protocol::ThreadId;
use codex_utils_absolute_path::AbsolutePathBuf;
use color_eyre::eyre::Result;
use color_eyre::eyre::eyre;
use tokio::sync::mpsc::UnboundedReceiver;

async fn next_review(events: &mut UnboundedReceiver<AppEvent>) -> Result<Event> {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while let Some(event) = events.recv().await {
            if let AppEvent::PlanReview(event) = event
                && !matches!(&event, Event::Compared { .. })
            {
                return Ok(event);
            }
        }
        Err(eyre!("review event stream closed"))
    })
    .await?
}

// Switching away while a file is loading must neither open notes on the new
// conversation nor lose the original review when that conversation is reopened.
#[tokio::test]
async fn plan_review_reopen_restores_saved_notes_only_for_the_selected_revision() -> Result<()> {
    let (mut app, mut events, _ops) = Box::pin(make_test_app_with_channels()).await;
    let home = tempfile::tempdir()?;
    app.local_settings.codex_home = AbsolutePathBuf::from_absolute_path(home.path())?;
    let mut server = Box::pin(start_config_write_test_app_server(&app)).await?;
    let mut tui = make_test_tui()?;
    let thread_id = ThreadId::new();
    app.chat_widget
        .handle_thread_session(test_thread_session(thread_id, app.config.cwd.to_path_buf()));
    let backend_id = server.backend_id();
    let open = |id: &str| Event::Open {
        thread_id,
        backend_id,
        item_id: id.into(),
        markdown: "First plan".into(),
    };
    let note = ReviewNote {
        id: 1,
        range: 0..5,
        quote: "First".into(),
        text: "Explain why".into(),
    };
    app.handle_plan_review(&mut tui, &mut server, open("original"))
        .await?;
    let loaded = next_review(&mut events).await?;
    let Event::Loaded {
        key,
        result: Ok(notes),
        ..
    } = &loaded
    else {
        return Err(eyre!("could not open original plan"));
    };
    assert_eq!(notes.as_slice(), []);
    let key = key.clone();
    app.handle_plan_review(&mut tui, &mut server, loaded)
        .await?;
    app.handle_plan_review(
        &mut tui,
        &mut server,
        Event::Save {
            key,
            before: vec![],
            after: vec![note.clone()],
        },
    )
    .await?;
    let saved = next_review(&mut events).await?;
    assert!(matches!(saved, Event::Saved { result: Ok(()), .. }));
    app.close_transcript_overlay(&mut tui);

    for (item, expected) in [("rewrite", vec![]), ("original", vec![note])] {
        app.handle_plan_review(&mut tui, &mut server, open(item))
            .await?;
        let loaded = next_review(&mut events).await?;
        let Event::Loaded {
            result: Ok(notes), ..
        } = &loaded
        else {
            return Err(eyre!("could not reopen {item}"));
        };
        assert_eq!(notes, &expected);
        app.active_thread_id = Some(ThreadId::new());
        app.handle_plan_review(&mut tui, &mut server, loaded)
            .await?;
        assert!(app.overlay.is_none());
        app.active_thread_id = Some(thread_id);
    }
    server.shutdown().await?;
    Ok(())
}
