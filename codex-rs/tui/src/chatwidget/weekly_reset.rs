//! Both /status and /usage enter the same account-bound confirmation flow.
use super::AppEvent;
use super::ChatWidget;
use super::RATE_LIMIT_RESET_VIEW_ID;
use super::SelectionItem;
use super::SelectionViewParams;
use super::USAGE_MENU_VIEW_ID;
use crate::app_event::RateLimitRefreshOrigin;
use codex_app_server_protocol::GetAccountRateLimitsResponse;
use codex_app_server_protocol::RateLimitResetCreditsSummary;
use codex_app_server_protocol::ResetCreditConfirmation;
use codex_app_server_protocol::SetWeeklyResetParams;
use codex_app_server_protocol::WeeklyReset;
use codex_app_server_protocol::WeeklyResetState;

impl ChatWidget {
    pub(crate) fn weekly_reset_armed(&self) -> bool {
        self.weekly_reset
            .as_ref()
            .is_some_and(|reset| reset.state == WeeklyResetState::Armed)
    }

    pub(in crate::chatwidget) fn request_auto_reset(&mut self) {
        if !self.has_codex_backend_auth() {
            self.add_error_message("Sign in with ChatGPT to use /auto-reset.".into());
            return;
        }
        let request_id = self.show_rate_limit_reset_loading_popup();
        self.app_event_tx.send(AppEvent::RefreshRateLimits {
            origin: RateLimitRefreshOrigin::AutoReset { request_id },
        });
    }

    pub(crate) fn finish_auto_reset(
        &mut self,
        request_id: u64,
        read: Result<Option<RateLimitResetCreditsSummary>, String>,
        confirmation: Option<ResetCreditConfirmation>,
        weekly: Option<WeeklyReset>,
    ) -> Option<SetWeeklyResetParams> {
        if self.pending_rate_limit_reset_request_id != Some(request_id) {
            return None;
        }
        self.pending_rate_limit_reset_request_id = None;
        if self.bottom_pane.active_view_id() != Some(RATE_LIMIT_RESET_VIEW_ID) {
            return None;
        }
        self.bottom_pane
            .dismiss_view_by_id(RATE_LIMIT_RESET_VIEW_ID);
        let message = match (read, confirmation, weekly) {
            (Err(error), _, _) => format!("Could not check usage resets: {error}"),
            (Ok(None), _, _) => "No usage resets reported for this account.".into(),
            (Ok(Some(credits)), _, _) if credits.available_count <= 0 => {
                "No usage resets available for this account.".into()
            }
            (_, _, None) => {
                "Auto-redeem requires a saved ChatGPT account and a compatible managed server."
                    .into()
            }
            (_, _, Some(reset)) if reset.state == WeeklyResetState::Armed => {
                "Weekly auto-redeem is already armed. Cancel in /status or /usage.".into()
            }
            (Ok(Some(credits)), Some(confirmation), Some(reset))
                if self.weekly_reset.as_ref() == Some(&reset) =>
            {
                if let Some(credit) = credits
                    .redeemable_resets(chrono::Utc::now().timestamp())
                    .first()
                {
                    return Some(SetWeeklyResetParams::Arm {
                        confirmation,
                        credit_id: Some(credit.id.clone()),
                        revision: reset.revision,
                    });
                }
                "No eligible reset identified. Check /status for available credits.".into()
            }
            _ => "Reset availability changed. Run /auto-reset again.".into(),
        };
        self.add_error_message(message);
        None
    }

    pub(super) fn reset_action(&self) -> (bool, String) {
        match self.weekly_reset.as_ref().map(|reset| reset.state) {
            Some(WeeklyResetState::Armed) => {
                return (true, "Weekly auto-redeem armed · cancel".into());
            }
            Some(WeeklyResetState::Unconfirmed) => {
                return (true, "Last auto-redeem unconfirmed · check usage".into());
            }
            _ => {}
        }
        match (
            self.has_chatgpt_account(),
            self.available_rate_limit_reset_credits,
        ) {
            (true, Some(count)) if count > 0 => (true, format!("{count} available")),
            (true, None) => (true, "Check availability".into()),
            _ => (false, "None available".into()),
        }
    }

    pub(in crate::chatwidget) fn refresh_reset_action(&self) {
        if let Some(report) = self.active_status.upgrade() {
            report.set_reset_action(self.has_chatgpt_account().then(|| self.reset_action().1));
        }
    }

    pub(crate) fn update_reset_options(&mut self, response: &GetAccountRateLimitsResponse) {
        if let Some(credits) = &response.rate_limit_reset_credits {
            self.available_rate_limit_reset_credits = Some(credits.available_count);
        }
        if let Some(update) = &response.weekly_reset
            && self.weekly_reset.as_ref().is_none_or(|current| {
                current.account_id != update.account_id || current.revision < update.revision
            })
        {
            self.weekly_reset = Some(update.clone());
        }
        self.refresh_reset_action();
    }

    pub(crate) fn observe_weekly_reset(&mut self, update: WeeklyReset) -> bool {
        if !self.weekly_reset.as_ref().is_some_and(|previous| {
            previous.account_id == update.account_id && previous.revision < update.revision
        }) {
            return false;
        }
        match update.state {
            WeeklyResetState::Redeemed => {
                self.available_rate_limit_reset_credits = None;
                self.add_info_message("Auto-redeemed one usage reset.".into(), None);
            }
            WeeklyResetState::Unavailable => {
                self.add_warning_message("Auto-redeem stopped: the reset is unavailable.".into());
            }
            WeeklyResetState::NothingToReset => {
                self.add_info_message("Auto-redeem stopped: no reset was needed.".into(), None);
            }
            WeeklyResetState::Unconfirmed => self.add_warning_message(
                "Auto-redeem outcome unknown. Check /status before using another reset.".into(),
            ),
            WeeklyResetState::Off | WeeklyResetState::Armed => {}
        }
        self.weekly_reset = Some(update);
        self.refresh_reset_action();
        self.bottom_pane
            .replace_selection_view_if_present(USAGE_MENU_VIEW_ID, self.usage_menu_params());
        self.request_redraw();
        true
    }

    pub(crate) fn show_cancel_weekly_reset(&mut self) {
        if let Some(params) = self.cancel_weekly_reset_params() {
            self.bottom_pane.show_selection_view(params);
            self.request_redraw();
        }
    }

    pub(super) fn cancel_weekly_reset_params(&self) -> Option<SelectionViewParams> {
        let reset = self
            .weekly_reset
            .as_ref()
            .filter(|reset| reset.state == WeeklyResetState::Armed)?;
        let params = SetWeeklyResetParams::Cancel {
            account_id: reset.account_id.clone(),
            revision: reset.revision,
        };
        Some(SelectionViewParams {
            view_id: Some(RATE_LIMIT_RESET_VIEW_ID),
            title: Some("Weekly auto-redeem".into()),
            subtitle: Some("Use one reset when this account reaches its weekly limit, even if no chat is open.".into()),
            items: vec![
                SelectionItem {
                    name: "Keep armed".into(),
                    dismiss_on_select: true,
                    ..Default::default()
                },
                weekly_reset_action("Cancel auto-redeem", "Stop redeeming at the weekly limit", params),
            ],
            initial_selected_idx: Some(0),
            ..SelectionViewParams::confirmation()
        })
    }

    pub(crate) fn begin_weekly_reset(&mut self, params: &SetWeeklyResetParams) -> Option<u64> {
        let reset = self.weekly_reset.as_ref()?;
        match params {
            SetWeeklyResetParams::Arm { revision, .. }
                if *revision == reset.revision && !self.weekly_reset_armed() => {}
            SetWeeklyResetParams::Cancel {
                account_id,
                revision,
            } if *account_id == reset.account_id
                && *revision == reset.revision
                && self.weekly_reset_armed() => {}
            _ => {
                self.add_warning_message("Auto-redeem changed. Reopen the reset picker.".into());
                return None;
            }
        }
        Some(self.show_reset_progress("Saving weekly auto-redeem…", "Saving…"))
    }

    pub(crate) fn finish_weekly_reset(&mut self, id: u64, result: Result<(), String>) {
        if self.pending_rate_limit_reset_request_id != Some(id) {
            return;
        }
        self.pending_rate_limit_reset_request_id = None;
        let message = match result {
            Ok(()) if self.weekly_reset_armed() => {
                "Auto-redeem armed for this account’s weekly limit. Cancel in /status or /usage."
                    .to_string()
            }
            Ok(()) => "Weekly auto-redeem is off.".to_string(),
            Err(error) => format!("Could not confirm auto-redeem. Check /status. {error}"),
        };
        self.replace_rate_limit_reset_popup(Self::rate_limit_reset_message_params(&message));
    }

    pub(super) fn weekly_reset_action(
        &self,
        confirmation: &ResetCreditConfirmation,
        credit_id: Option<&str>,
    ) -> Option<SelectionItem> {
        self.weekly_reset
            .as_ref()
            .filter(|reset| reset.state != WeeklyResetState::Armed)
            .map(|reset| {
                weekly_reset_action(
                    "Auto-redeem once",
                    if credit_id.is_some() {
                        "At 100% weekly usage on this account, even after restart"
                    } else {
                        "Use the next available reset at 100% weekly, even after restart"
                    },
                    SetWeeklyResetParams::Arm {
                        confirmation: confirmation.clone(),
                        credit_id: credit_id.map(str::to_owned),
                        revision: reset.revision,
                    },
                )
            })
    }
}

fn weekly_reset_action(label: &str, detail: &str, params: SetWeeklyResetParams) -> SelectionItem {
    SelectionItem {
        name: label.into(),
        description: Some(detail.into()),
        actions: vec![Box::new(move |tx| {
            tx.send(AppEvent::SetWeeklyReset(params.clone()));
        })],
        dismiss_on_select: true,
        ..Default::default()
    }
}
