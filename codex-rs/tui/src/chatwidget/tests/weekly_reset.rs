use super::*;

// A later account read or another chat's notification can race the mutation reply.
#[tokio::test]
async fn weekly_reset_uses_the_chosen_credit_and_rejects_stale_account_events() {
    use codex_app_server_protocol::SetWeeklyResetParams;
    use codex_app_server_protocol::WeeklyReset;
    use codex_app_server_protocol::WeeklyResetState;

    let (mut chat, mut rx, _ops) = make_chatwidget_manual(None).await;
    set_chatgpt_auth(&mut chat);
    chat.dispatch_command_with_args(SlashCommand::Reserve, "12%".into(), Vec::new());
    assert_matches!(
        rx.try_recv(),
        Ok(AppEvent::WeeklyReserve { percent: Some(12) })
    );
    let mut state = WeeklyReset {
        account_id: "account".into(),
        revision: 0,
        state: WeeklyResetState::Off,
    };
    chat.weekly_reset = Some(state.clone());
    let now = chrono::Utc::now().timestamp();
    for count in [0, 4] {
        chat.dispatch_command(SlashCommand::AutoReset);
        let Ok(AppEvent::RefreshRateLimits {
            origin: RateLimitRefreshOrigin::AutoReset { request_id },
        }) = rx.try_recv()
        else {
            panic!("expected a fresh account read");
        };
        let credits = detailed_reset_credits(
            count,
            vec![
                reset_credit("forever", None),
                reset_credit("expired", Some(now - 1)),
                reset_credit("later", Some(now + 900)),
                reset_credit("first", Some(now + 600)),
            ],
        );
        let arm = chat.finish_auto_reset(
            request_id,
            Ok(Some(credits)),
            Some(reset_credit_confirmation()),
            Some(state.clone()),
        );
        if count == 0 {
            assert!(arm.is_none());
            while rx.try_recv().is_ok() {}
        } else {
            assert_matches!(arm, Some(SetWeeklyResetParams::Arm { credit_id: Some(id), revision: 0, .. }) if id == "first");
        }
    }
    let id = chat.show_rate_limit_reset_loading_popup();
    assert!(chat.finish_rate_limit_reset_credits_refresh(
        id,
        Vec::new(),
        Ok(detailed_reset_credits(
            1,
            vec![reset_credit("chosen", None)]
        )),
        Some(reset_credit_confirmation())
    ));
    chat.handle_key_event(KeyCode::Enter.into());
    show_rate_limit_reset_confirmation_from_event(&mut chat, &mut rx);
    chat.handle_key_event(KeyCode::Down.into());
    chat.handle_key_event(KeyCode::Enter.into());
    let Ok(AppEvent::SetWeeklyReset(params)) = rx.try_recv() else {
        panic!("expected weekly authorization")
    };
    assert_matches!(&params, SetWeeklyResetParams::Arm {credit_id: Some(id), revision: 0, ..} if id == "chosen");
    let pending = chat.begin_weekly_reset(&params).unwrap();
    assert!(!chat.weekly_reset_armed());
    state.state = WeeklyResetState::Armed;
    state.revision = 1;
    assert!(chat.observe_weekly_reset(state.clone()));
    chat.finish_weekly_reset(pending, Ok(()));
    dismiss_popup(&mut chat);
    assert!(!chat.observe_weekly_reset(WeeklyReset {
        account_id: "other".into(),
        revision: 2,
        state: WeeklyResetState::Redeemed
    }));
    assert!(chat.weekly_reset_armed());
    chat.show_cancel_weekly_reset();
    chat.handle_key_event(KeyCode::Down.into());
    chat.handle_key_event(KeyCode::Enter.into());
    assert_matches!(
        rx.try_recv(),
        Ok(AppEvent::SetWeeklyReset(SetWeeklyResetParams::Cancel {
            revision: 1,
            ..
        }))
    );
    assert!(chat.observe_weekly_reset(WeeklyReset {
        revision: 2,
        state: WeeklyResetState::Off,
        ..state.clone()
    }));
    assert!(!chat.observe_weekly_reset(state));
    assert!(!chat.weekly_reset_armed());
}
