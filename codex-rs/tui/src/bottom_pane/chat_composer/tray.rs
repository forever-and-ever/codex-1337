//! Right-aligned indicators on the composer's bottom padding row.
use crate::style::StatusTone;
use crate::style::status_style;
use crate::ui_consts::LIVE_PREFIX_COLS;
use codex_app_server_protocol::AlarmSummary;
use codex_app_server_protocol::PromptCacheEstimate;
use codex_protocol::config_types::ServiceTier;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::text::Span;

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct ComposerTray<'a> {
    pub(crate) service_tier: Option<&'a str>,
    pub(crate) cache: PromptCacheEstimate,
    pub(crate) weekly_reset: bool,
    pub(crate) weekly_reserve_percent: Option<std::num::NonZeroU8>,
    pub(crate) alarms: &'a [AlarmSummary],
}

impl Default for ComposerTray<'_> {
    fn default() -> Self {
        Self {
            service_tier: None,
            cache: PromptCacheEstimate::Cold,
            weekly_reset: false,
            weekly_reserve_percent: None,
            alarms: &[],
        }
    }
}

impl ComposerTray<'_> {
    pub(super) fn render(self, composer: Rect, buf: &mut Buffer) {
        if composer.height < 3 {
            return;
        }
        let right = composer.right().saturating_sub(1);
        let available = right.saturating_sub(composer.x.saturating_add(LIVE_PREFIX_COLS + 1));
        let cold = !matches!(self.cache, PromptCacheEstimate::Warm { expires_at } if expires_at > chrono::Utc::now().timestamp());
        // Keep whole indicators, in priority order. Never clip a deadline or overwrite input.
        let indicators = [
            self.weekly_reset.then(|| {
                let label = if available >= 14 {
                    "↻ weekly reset"
                } else {
                    "↻"
                };
                Line::from(Span::styled(label, status_style(StatusTone::Attention)))
            }),
            super::alarm_indicator::line(self.alarms),
            self.weekly_reserve_percent
                .map(|percent| Line::from(format!("{percent}% reserved").cyan())),
            self.service_tier.and_then(|tier| {
                let bolts = match tier {
                    "ultrafast" => "⚡⚡",
                    _ if ServiceTier::from_request_value(tier) == Some(ServiceTier::Fast) => "⚡",
                    _ => return None,
                };
                Some(Line::from(Span::styled(
                    bolts,
                    status_style(StatusTone::Attention),
                )))
            }),
            cold.then(|| Line::from("\u{F0717}".cyan())),
        ];
        let mut left = right;
        for line in indicators.into_iter().flatten() {
            let width = u16::try_from(line.width()).unwrap_or(u16::MAX);
            let gap = if left == right { 0 } else { 2 };
            let remaining = available - (right - left);
            if remaining >= gap && width <= remaining - gap {
                left -= width + gap;
                buf.set_line(left, composer.bottom() - 1, &line, width);
            }
        }
    }
}

#[cfg(test)]
#[path = "tray_tests.rs"]
mod tests;
