use std::sync::Arc;

use codex_app_server_protocol::ItemCompletedNotification;
use codex_app_server_protocol::ThreadBranchAlternative;
use codex_app_server_protocol::ThreadBranchHead;
use codex_app_server_protocol::ThreadBranchSplit;
use codex_app_server_protocol::ThreadRevertedNotification;
use codex_app_server_protocol::UserInput;
use color_eyre::eyre::Result;
use ratatui::layout::Size;

use super::*;
use crate::app::owned_transcript::tests::attach_thread;
use crate::app::owned_transcript::tests::buffer_text;
use crate::app::tests::make_test_app_with_channels;
use crate::custom_terminal::test_support::last_rendered_buffer;
use crate::history_cell::new_user_prompt;
use crate::prompt_order::UserPromptIdentity;

#[tokio::test]
async fn only_possible_replacement_receipts_refresh_prompt_badges() -> Result<()> {
    for local in [true, false] {
        let (mut app, _, _) = make_test_app_with_channels().await;
        let thread_id = ThreadId::new();
        attach_thread(&mut app, thread_id);
        let mut tui = tui::test_support::make_test_tui()?;
        tui.set_owned_screen(/*owned*/ true)?;
        app.badge_request = BadgeRequest::Scoped(BadgeRead {
            thread_id,
            epoch: app.reconnect.connection_epoch,
            phase: Phase::Due(Attempt::Refresh),
        });
        let start_read = |app: &mut App| {
            if let BadgeRequest::Scoped(read) = &mut app.badge_request {
                read.phase.start()
            } else {
                None
            }
        };
        let user_receipt = |leaf: &str| {
            ServerNotification::ItemCompleted(ItemCompletedNotification::new(
                thread_id.to_string(),
                leaf.to_owned(),
                ThreadItemPayload::UserMessage {
                    id: format!("{leaf}-prompt"),
                    client_id: None,
                    source_response_item_id: None,
                    content: vec![UserInput::Text {
                        text: "Repeated text".into(),
                        text_elements: Vec::new(),
                    }],
                },
                /*started_at_ms*/ None,
                /*completed_at_ms*/ 1,
            ))
        };
        let response = |live: &str, latest: &str, splits| ThreadBranchesReadResponse {
            live: ThreadBranchHead {
                leaf_id: live.to_owned(),
                revision: "revision".into(),
            },
            leaf_id: live.to_owned(),
            latest_leaf_id: latest.to_owned(),
            splits,
        };

        let initial =
            start_read(&mut app).ok_or_else(|| color_eyre::eyre::eyre!("initial read"))?;
        app.accept_prompt_badges(
            &mut tui,
            initial,
            Ok(response("initial", "initial", vec![])),
        );
        app.invalidate_prompt_badges_on(&user_receipt("ordinary-followup"));
        assert!(
            start_read(&mut app).is_none(),
            "ordinary chat needs no tree read"
        );

        if local {
            app.invalidate_prompt_badges();
        } else {
            app.invalidate_prompt_badges_on(&ServerNotification::ThreadReverted(
                ThreadRevertedNotification {
                    thread_id: thread_id.to_string(),
                },
            ));
        }
        let cutover =
            start_read(&mut app).ok_or_else(|| color_eyre::eyre::eyre!("cutover read"))?;
        // A remote writer can admit the replacement while this client's cutover read is in flight.
        if !local {
            app.invalidate_prompt_badges_on(&user_receipt("replacement"));
        }
        app.accept_prompt_badges(
            &mut tui,
            cutover,
            Ok(response("candidate", "initial", vec![])),
        );
        if local {
            assert!(
                start_read(&mut app).is_none(),
                "an empty edit is not a variant"
            );
            app.invalidate_prompt_badges_on(&user_receipt("replacement"));
        }

        let replacement = start_read(&mut app)
            .ok_or_else(|| color_eyre::eyre::eyre!("replacement admission must refresh"))?;
        let mut prompt = new_user_prompt("Repeated text".into(), vec![], vec![], vec![]);
        prompt.prompt_identity = UserPromptIdentity::from_item(
            Some("replacement"),
            "replacement-prompt",
            /*client_id*/ None,
            /*source_response_item_id*/ None,
        );
        app.transcript_cells = vec![Arc::new(prompt)];
        let alternative = |leaf: &str| ThreadBranchAlternative {
            leaf_id: leaf.to_owned(),
            turn_id: leaf.to_owned(),
            item_id: format!("{leaf}-prompt"),
        };
        app.accept_prompt_badges(
            &mut tui,
            replacement,
            Ok(response(
                "replacement",
                "replacement",
                vec![ThreadBranchSplit {
                    turn_id: "replacement".into(),
                    item_id: "replacement-prompt".into(),
                    alternatives: vec![alternative("initial"), alternative("replacement")],
                }],
            )),
        );
        app.render_owned_transcript(&mut tui, Size::new(80, 14))?;
        let painted = buffer_text(last_rendered_buffer(&tui.terminal));
        assert!(painted.contains("User (2/2)"), "{painted}");
        app.invalidate_prompt_badges_on(&user_receipt("ordinary-after-edit"));
        assert!(
            start_read(&mut app).is_none(),
            "ordinary followup needs no tree read"
        );
    }
    Ok(())
}
