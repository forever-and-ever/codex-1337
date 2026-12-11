use super::super::helpers::format_reset_timestamp;
use super::super::rate_limits::RateLimitSnapshotDisplay;
use super::super::rate_limits::RateLimitWindowDisplay;
use super::super::rate_limits::StatusRateLimitData;
use super::super::rate_limits::compose_rate_limit_data_many;
use super::StatusReport;
use crate::clock_format::ClockFormat;
use chrono::DateTime;
use chrono::Local;
use chrono::Utc;
use codex_app_server_protocol::AccountQuota;
use codex_app_server_protocol::AccountQuotaWindow;

pub(crate) fn claude_quota_data(
    quota: Option<&AccountQuota>,
    now: DateTime<Local>,
    clock_format: ClockFormat,
) -> StatusRateLimitData {
    let Some(quota) = quota else {
        return StatusRateLimitData::Unavailable;
    };
    let captured_at = captured_at(quota);
    // Model-scoped weekly meters follow the account-wide windows, one bucket per model.
    let snapshots = std::iter::once(claude_quota_snapshot(quota, now, clock_format))
        .chain(
            quota
                .seven_day_models
                .iter()
                .map(|scoped| RateLimitSnapshotDisplay {
                    limit_id: format!("claude:{}", scoped.model),
                    limit_name: scoped.model.clone(),
                    secondary: Some(window_display(
                        &scoped.window,
                        10_080,
                        captured_at,
                        now,
                        clock_format,
                    )),
                    ..bucket(captured_at.unwrap_or(now))
                }),
        )
        .collect::<Vec<_>>();
    let data = compose_rate_limit_data_many(&snapshots, now);
    match data {
        StatusRateLimitData::Available(rows)
            if quota.captured_at.is_none() || quota.error.is_some() =>
        {
            StatusRateLimitData::Stale(rows)
        }
        data => data,
    }
}

pub(crate) fn claude_quota_snapshot(
    quota: &AccountQuota,
    now: DateTime<Local>,
    clock_format: ClockFormat,
) -> RateLimitSnapshotDisplay {
    let captured_at = captured_at(quota);
    let [primary, secondary] =
        [(&quota.five_hour, 300), (&quota.seven_day, 10_080)].map(|(window, minutes)| {
            window
                .as_ref()
                .map(|window| window_display(window, minutes, captured_at, now, clock_format))
        });
    RateLimitSnapshotDisplay {
        primary,
        secondary,
        ..bucket(captured_at.unwrap_or(now))
    }
}

/// The account-wide bucket, without windows.
fn bucket(captured_at: DateTime<Local>) -> RateLimitSnapshotDisplay {
    RateLimitSnapshotDisplay {
        limit_id: "codex".to_string(),
        limit_name: "codex".to_string(),
        normal_model_slug: None,
        captured_at,
        primary: None,
        secondary: None,
        credits: None,
        individual_limit: None,
    }
}

fn captured_at(quota: &AccountQuota) -> Option<DateTime<Local>> {
    quota
        .captured_at
        .and_then(|seconds| DateTime::<Utc>::from_timestamp(seconds, 0))
        .map(|timestamp| timestamp.with_timezone(&Local))
}

fn window_display(
    window: &AccountQuotaWindow,
    minutes: i64,
    captured_at: Option<DateTime<Local>>,
    now: DateTime<Local>,
    clock_format: ClockFormat,
) -> RateLimitWindowDisplay {
    RateLimitWindowDisplay {
        captured_at: captured_at.unwrap_or(now),
        used_percent: (100.0 - window.remaining_percent).clamp(0.0, 100.0),
        resets_at_unix: window.resets_at,
        resets_at: window
            .resets_at
            .and_then(|seconds| DateTime::<Utc>::from_timestamp(seconds, 0))
            .map(|timestamp| {
                format_reset_timestamp(
                    timestamp.with_timezone(&Local),
                    captured_at.unwrap_or(now),
                    clock_format,
                )
            }),
        window_minutes: Some(minutes),
    }
}

impl StatusReport {
    pub(crate) fn finish_claude_quota_refresh(&self, data: StatusRateLimitData) {
        let mut state = self
            .rate_limit_state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.rate_limits = data;
        state.refreshing_rate_limits = false;
    }
}

#[cfg(test)]
#[path = "claude_quota_tests.rs"]
mod tests;
