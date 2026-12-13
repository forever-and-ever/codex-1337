use super::tests::attach_thread;
use super::tests::buffer_text;
use super::*;
use crate::app::tests::make_test_app_with_channels;
use crate::app::tests::observed_app_event;
use crate::app_command::AppCommand as Op;
use crossterm::event::MouseButton::Left;
use crossterm::event::MouseEvent;
use crossterm::event::MouseEventKind::Down;

#[tokio::test]
async fn blocking_question_card_beside_or_above_the_prompt_keeps_both_drafts() -> Result<()> {
    let (mut app, mut events, _ops) = make_test_app_with_channels().await;
    let thread = ThreadId::new();
    attach_thread(&mut app, thread);
    app.chat_widget.apply_external_edit("main draft".into());
    app.chat_widget.set_composer_cursor(4);
    let mut server = Box::pin(crate::start_embedded_app_server_for_picker(&app.config)).await?;
    app.chat_widget
        .handle_request_user_input_now(crate::bottom_pane::UserInputRequest {
            request_id: codex_app_server_protocol::RequestId::Integer(5),
            thread_id: thread,
            questions: vec![codex_app_server_protocol::ToolRequestUserInputQuestion {
                id: "passphrase".into(),
                header: "Passphrase".into(),
                question: "Which passphrase?".into(),
                is_other: false,
                is_secret: true,
                options: None,
            }],
            is_blocking: true,
        });

    for width in [154, 80, 48] {
        let size = Size::new(width, /*height*/ 24);
        let mut tui = tui::test_support::make_test_tui_with_size(size)?;
        tui.set_owned_screen(/*owned*/ true)?;
        let prompt = app.render_owned_transcript(&mut tui, size)?;
        let (_, card) = app
            .conversation_frame
            .painted_question
            .expect("painted card");
        assert!(card.bottom() <= prompt.top());
        if width == 154 {
            assert!(card.x >= 80 && card.width >= 66);
        } else {
            assert_eq!(card.x, 0);
        }
        let screen = buffer_text(crate::custom_terminal::test_support::last_rendered_buffer(
            &tui.terminal,
        ));
        assert!(screen.contains("Waiting for you") && screen.contains("Which passphrase?"));
        assert!(screen.contains("main draft") && screen.contains("to answer"));
        assert!(!app.chat_widget.question_card_is_focused());
        tui.set_owned_screen(/*owned*/ false)?;
    }

    let size = Size::new(/*width*/ 80, /*height*/ 24);
    let mut tui = tui::test_support::make_test_tui_with_size(size)?;
    tui.set_owned_screen(/*owned*/ true)?;
    app.render_owned_transcript(&mut tui, size)?;
    let (_, card) = app
        .conversation_frame
        .painted_question
        .expect("painted card");
    let click = TuiEvent::Mouse(MouseEvent {
        kind: Down(Left),
        column: card.x + 1,
        row: card.y + 1,
        modifiers: KeyModifiers::NONE,
    });
    assert!(app.handle_owned_transcript_event(&mut tui, &mut server, &click)?);
    assert!(app.chat_widget.question_card_is_focused());
    app.chat_widget.handle_paste("abcd".into());
    app.chat_widget.handle_key_event(KeyCode::Left.into());
    app.render_owned_transcript(&mut tui, size)?;
    let screen = buffer_text(crate::custom_terminal::test_support::last_rendered_buffer(
        &tui.terminal,
    ));
    assert!(screen.contains("main draft") && !screen.contains("abcd"));

    app.handle_tui_event(&mut tui, &mut server, TuiEvent::Key(KeyCode::Esc.into()))
        .await?;
    assert!(!app.chat_widget.question_card_is_focused());
    assert!(
        !std::iter::from_fn(|| events.try_recv().ok()).any(|event| matches!(
            observed_app_event(&event),
            AppEvent::SubmitThreadOp {
                op: Op::UserInputAnswer { .. },
                ..
            }
        ))
    );
    app.chat_widget.handle_paste(" updated".into());
    assert_eq!(
        app.chat_widget.composer_text_with_pending(),
        "main updated draft"
    );

    app.handle_tui_event(
        &mut tui,
        &mut server,
        TuiEvent::Key(KeyEvent::new(KeyCode::Up, KeyModifiers::ALT)),
    )
    .await?;
    assert!(app.chat_widget.question_card_is_focused());
    app.chat_widget.handle_paste("X".into());
    app.chat_widget.handle_key_event(KeyCode::Enter.into());
    let answer = std::iter::from_fn(|| events.try_recv().ok()).find_map(|event| {
        let AppEvent::SubmitThreadOp {
            op: Op::UserInputAnswer { response, .. },
            thread_id,
        } = observed_app_event(&event)
        else {
            return None;
        };
        assert_eq!(*thread_id, thread);
        response
            .answers
            .get("passphrase")
            .map(|answer| answer.answers.clone())
    });
    assert_eq!(answer, Some(vec!["user_note: abcXd".to_string()]));
    app.render_owned_transcript(&mut tui, size)?;
    assert!(app.conversation_frame.painted_question.is_none());
    let screen = buffer_text(crate::custom_terminal::test_support::last_rendered_buffer(
        &tui.terminal,
    ));
    assert!(screen.contains("main updated draft") && !screen.contains("abcXd"));

    tui.set_owned_screen(/*owned*/ false)?;
    server.shutdown().await?;
    Ok(())
}
