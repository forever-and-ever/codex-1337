//! `/goal quotabox` arguments and server replies.

use codex_protocol::Usd;
use codex_protocol::goal_boxes::GoalBoxes;
use codex_protocol::goal_boxes::QuotaGauge;
use codex_protocol::goal_boxes::QuotaReading;
use codex_protocol::goal_boxes::Quotabox;

const QUOTABOX_USAGE: &str = "Usage: /goal quotabox [<percent>%|$<dollars>|clear]";

/// A `/goal quotabox` or `/goal stopat` command.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum GoalBoxCommand {
    /// Show the goal's quota floor.
    Show,
    /// Set the quotabox, or clear it.
    Quotabox(Option<Quotabox>),
}

pub(crate) struct BoxNote {
    pub(crate) headline: &'static str,
    pub(crate) detail: Option<String>,
}

impl GoalBoxCommand {
    /// Parses `/goal quotabox` arguments: a percent of the weekly quota left, dollars, or
    /// `clear`.
    pub(crate) fn quotabox(args: &str) -> Result<Self, String> {
        let args = args.trim();
        if args.is_empty() {
            return Ok(Self::Show);
        }
        if args.eq_ignore_ascii_case("clear") {
            return Ok(Self::Quotabox(None));
        }
        let quotabox = match args.strip_suffix('%') {
            Some(percent) => percent
                .trim()
                .parse::<u8>()
                .ok()
                .filter(|percent| (1..=99).contains(percent))
                .map(|percent| Quotabox::WeeklyPercentLeft { percent }),
            None => args
                .strip_prefix('$')
                .or_else(|| args.strip_suffix('$'))
                .and_then(|dollars| dollars.trim().parse::<Usd>().ok())
                .filter(|usd| usd.nanodollars() > 0)
                .map(|usd| Quotabox::UsdAvailable { usd }),
        };
        quotabox
            .map(|quotabox| Self::Quotabox(Some(quotabox)))
            .ok_or_else(|| format!("Cannot read '{args}' as a quota level. {QUOTABOX_USAGE}"))
    }

    pub(crate) fn note(self, boxes: GoalBoxes, gauge: Option<&QuotaGauge>) -> BoxNote {
        let (headline, detail) = match (self, boxes.quotabox) {
            (Self::Show, None) => ("No quotabox", Some(QUOTABOX_USAGE.to_string())),
            (Self::Show, Some(limit)) => ("Quotabox", Some(quotabox_text(limit, gauge))),
            (Self::Quotabox(_), Some(limit)) => ("Quotabox set", Some(quotabox_text(limit, gauge))),
            (Self::Quotabox(_), None) => ("Quotabox cleared", None),
        };
        BoxNote { headline, detail }
    }
}

fn quotabox_text(quotabox: Quotabox, gauge: Option<&QuotaGauge>) -> String {
    let now = match gauge {
        Some(QuotaGauge::Read {
            reading: QuotaReading::WeeklyPercentLeft { percent },
        }) => format!("; now {percent:.0}% left"),
        Some(QuotaGauge::Read {
            reading: QuotaReading::UsdAvailable { usd },
        }) => format!("; now {usd} available"),
        Some(QuotaGauge::Unavailable { message }) => format!("; quota unreadable: {message}"),
        None => String::new(),
    };
    format!("The goal pauses at {quotabox}{now}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn goal_box_grammar() {
        let quotabox = |level| Ok(GoalBoxCommand::Quotabox(Some(level)));
        let usd = |nanos| Quotabox::UsdAvailable {
            usd: Usd::from_nanodollars(nanos),
        };
        assert_eq!(GoalBoxCommand::quotabox(""), Ok(GoalBoxCommand::Show));
        assert_eq!(
            GoalBoxCommand::quotabox("clear"),
            Ok(GoalBoxCommand::Quotabox(None))
        );
        for (args, level) in [
            ("30%", Quotabox::WeeklyPercentLeft { percent: 30 }),
            ("5 %", Quotabox::WeeklyPercentLeft { percent: 5 }),
            ("$20", usd(20_000_000_000)),
            ("20$", usd(20_000_000_000)),
            ("$12.50", usd(12_500_000_000)),
        ] {
            assert_eq!(GoalBoxCommand::quotabox(args), quotabox(level), "{args}");
        }
        for args in ["0%", "100%", "30", "$0", "$-5", "much"] {
            assert!(GoalBoxCommand::quotabox(args).is_err(), "{args}");
        }
    }
}
