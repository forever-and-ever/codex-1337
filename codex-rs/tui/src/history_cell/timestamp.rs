//! Local wall-clock labels captured from app-server item lifecycle events.

use chrono::DateTime;
use chrono::Local;
use chrono::NaiveTime;
use ratatui::style::Stylize;
use ratatui::text::Span;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct HistoryTimestamp(NaiveTime);

impl HistoryTimestamp {
    pub(crate) fn from_millis(timestamp: i64) -> Option<Self> {
        // Zero is used by synthetic notifications that have no event clock.
        (timestamp > 0)
            .then(|| DateTime::from_timestamp_millis(timestamp))
            .flatten()
            .map(|time| Self(time.with_timezone(&Local).time()))
    }

    /// A streamed reply keeps its opening time when loaded from history.
    pub(crate) fn response(
        started_at_ms: Option<i64>,
        completed_at_ms: Option<i64>,
    ) -> Option<Self> {
        started_at_ms
            .and_then(Self::from_millis)
            .or_else(|| completed_at_ms.and_then(Self::from_millis))
    }

    /// The clock, right-aligned in its column.
    pub(crate) fn span(self) -> Span<'static> {
        let width = usize::from(crate::transcript_geometry::CLOCK_COLUMNS) - 1;
        format!("{:>width$} ", self.0.format("%H:%M").to_string())
            .reset()
            .dim()
    }
}

pub(crate) fn agent_prefix(first: bool) -> Span<'static> {
    if first { "• ".dim() } else { "  ".into() }
}

#[cfg(test)]
#[path = "timestamp_tests.rs"]
mod tests;
