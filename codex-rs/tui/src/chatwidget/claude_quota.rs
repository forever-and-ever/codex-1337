use super::ChatWidget;
use super::status_controls::next_status_request_id;
use crate::app_event::AppEvent;
use crate::status::{
    RateLimitSnapshotDisplay, StatusAccountDisplay, claude_quota_data, claude_quota_snapshot,
};
use chrono::Local;
use codex_app_server_protocol::AccountQuota;
use codex_model_provider_info::CLAUDE_SUBSCRIPTION_PROVIDER_ID;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct ClaudeQuota {
    pub(super) visible: bool,
    poll: Poll,
    snapshot: Option<RateLimitSnapshotDisplay>,
}

#[derive(Default)]
enum Poll {
    #[default]
    Due,
    Reading(u64),
    RetryAt(Instant),
}

impl ChatWidget {
    fn claude_account_id(&self) -> Option<&str> {
        match self.status_account_display()? {
            StatusAccountDisplay::ClaudeSubscription { id, .. } => id.as_deref(),
            _ => None,
        }
    }

    pub(super) fn status_line_quota_snapshot(&self) -> Option<&RateLimitSnapshotDisplay> {
        if self.quota_provider_id() == CLAUDE_SUBSCRIPTION_PROVIDER_ID {
            self.claude_account_id()?;
            self.claude_quota.snapshot.as_ref()
        } else {
            self.rate_limit_snapshots_by_limit_id.get("codex")
        }
    }

    pub(crate) fn claude_quota_deadline(&self) -> Option<Instant> {
        if !self.claude_quota.visible || self.quota_provider_id() != CLAUDE_SUBSCRIPTION_PROVIDER_ID
        {
            return None;
        }
        self.claude_account_id()?;
        match self.claude_quota.poll {
            Poll::Due => Some(Instant::now()),
            Poll::Reading(_) => None,
            Poll::RetryAt(at) => Some(at),
        }
    }

    pub(crate) fn request_claude_quota(&mut self) -> Option<u64> {
        let account = self.claude_account_id()?;
        if let Poll::Reading(id) = self.claude_quota.poll {
            return Some(id);
        }
        let request_id = next_status_request_id();
        self.app_event_tx.send(AppEvent::RefreshClaudeQuota {
            request_id,
            account: account.to_owned(),
        });
        self.claude_quota.poll = Poll::Reading(request_id);
        Some(request_id)
    }

    pub(super) fn request_status_with_claude_quota(&mut self) -> bool {
        if !matches!(
            self.status_account_display(),
            Some(StatusAccountDisplay::ClaudeSubscription { .. })
        ) {
            return false;
        }
        let id = self.request_claude_quota();
        self.add_status_output(id.is_some(), id);
        true
    }

    pub(crate) fn finish_status_claude_quota_refresh(
        &mut self,
        request_id: u64,
        result: &Result<Option<AccountQuota>, String>,
    ) {
        if !matches!(self.claude_quota.poll, Poll::Reading(id) if id == request_id) {
            return;
        }
        let quota = result
            .as_ref()
            .ok()
            .and_then(Option::as_ref)
            .filter(|q| Some(q.id.as_str()) == self.claude_account_id());
        let now = Local::now();
        let retry = quota.map_or(60, |q| q.retry_after_sec.max(1));
        let completed = Instant::now();
        self.claude_quota.poll = Poll::RetryAt(
            completed
                .checked_add(Duration::from_secs(retry))
                .unwrap_or_else(|| completed + Duration::from_hours(24)),
        );
        self.claude_quota.snapshot = quota
            .filter(|q| q.error.is_none() && q.captured_at.is_some())
            .map(|q| claude_quota_snapshot(q, now, self.clock_format));
        let mut data = None;
        for (_, handle) in self
            .refreshing_status_outputs
            .extract_if(.., |(id, _)| *id == request_id)
        {
            let data = data.get_or_insert_with(|| claude_quota_data(quota, now, self.clock_format));
            handle.finish_claude_quota_refresh(data.clone());
        }
        if data.is_some() {
            self.flush_status_outputs();
        }
        self.refresh_status_surfaces();
        self.request_redraw();
    }
}
