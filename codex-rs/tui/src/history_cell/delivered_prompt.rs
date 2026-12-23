//! Delivered prompts are model input, not entries in the user's composer history.

use super::HistoryCell;
use super::HistoryTimestamp;
use super::Line;
use super::Stylize;
use super::activity_parts::ActivityParts;
use super::activity_parts::FoldState;
use super::delegation::render_message_body;
use super::markdown_render_cache::MarkdownRenderCache;
use super::output_provenance::OutputMode;
use super::sanitize_user_text;
use crate::dynamic_tools::DelegatedMessage;
use crate::markdown_render::ListSpacing;
use crate::terminal_hyperlinks::HyperlinkLine;
use crate::terminal_hyperlinks::prefix_hyperlink_lines;
use crate::terminal_hyperlinks::visible_lines;
use crate::transcript_view::EntryKind;
use crate::transcript_view::FeedEntry;
use crate::warpaint::Figure;
use codex_app_server_protocol::FunctionCallOutputKind;
use codex_protocol::models::FunctionCallOutputBody;
use codex_protocol::step_admission::ArrivalKind;

#[derive(Debug)]
enum Source {
    Thread {
        sender: String,
        sent_at: Option<i64>,
    },
    Delegation,
    Automation,
}

#[derive(Debug)]
pub(crate) struct DeliveredPromptCell {
    source: Source,
    text: String,
    rendered_lines: MarkdownRenderCache,
}

impl DeliveredPromptCell {
    pub(crate) fn new(message: DelegatedMessage) -> Self {
        Self {
            source: Source::Thread {
                sender: message
                    .source_thread_name
                    .unwrap_or(message.source_thread_id),
                sent_at: message.sent_at,
            },
            text: message.input,
            rendered_lines: MarkdownRenderCache::default(),
        }
    }

    pub(crate) fn from_output(
        kind: Option<FunctionCallOutputKind>,
        name: &str,
        namespace: Option<&str>,
        output: &FunctionCallOutputBody,
    ) -> Option<Self> {
        if matches!(kind, None | Some(FunctionCallOutputKind::Delegation))
            && let Some(message) = DelegatedMessage::from_tool_output(name, namespace, output)
        {
            return Some(Self::new(message));
        }
        let (source, text) = if let Some(instructions) =
            codex_state::automation_instructions(kind, namespace, name, output)
        {
            (Source::Automation, instructions.to_owned())
        } else if let (Some(FunctionCallOutputKind::Delegation), FunctionCallOutputBody::Text(text)) =
            (kind, output)
            && !text.trim().is_empty()
        {
            (
                Source::Delegation,
                codex_state::delegation_input(text).unwrap_or_else(|| text.clone()),
            )
        } else {
            return None;
        };
        Some(Self {
            source,
            text,
            rendered_lines: MarkdownRenderCache::default(),
        })
    }

    fn body(&self, width: u16) -> Vec<HyperlinkLine> {
        self.rendered_lines.render(width, ListSpacing::Uniform, || {
            render_message_body(&self.text, width)
        })
    }
}

impl FeedEntry for DeliveredPromptCell {
    fn feed_kind(&self) -> EntryKind {
        EntryKind::Arrival(match self.source {
            Source::Automation => ArrivalKind::Injection,
            Source::Thread { .. } | Source::Delegation => ArrivalKind::InterAgent,
        })
    }

    fn feed_id(&self) -> String {
        // Coordination envelopes have no delivery ID. Each retained immutable cell is distinct,
        // even when the same sender sends identical text twice.
        format!("message:{self:p}")
    }

    fn feed_title(&self) -> Line<'static> {
        let sender = match &self.source {
            Source::Thread { sender, .. } => sender.as_str(),
            Source::Automation => return Line::from("Scheduled task".bold()),
            Source::Delegation => return Line::from("Prompt".bold()),
        };
        let sender = sanitize_user_text(sender.into()).replace(['\n', '\t'], " ");
        Line::from(vec![
            "Message".bold(),
            format!("  Sent by {sender}").fg(Figure::InkMuted.color()),
        ])
    }

    fn feed_body(&self, width: u16, _expanded: &FoldState, _mode: OutputMode) -> ActivityParts {
        ActivityParts {
            lines: self.body(width),
            ..ActivityParts::default()
        }
    }
}

impl HistoryCell for DeliveredPromptCell {
    fn transcript_timestamp(&self) -> Option<HistoryTimestamp> {
        match self.source {
            Source::Thread { sent_at, .. } => sent_at.and_then(HistoryTimestamp::from_millis),
            _ => None,
        }
    }

    fn display_lines(&self, width: u16) -> Vec<Line<'static>> {
        visible_lines(self.display_hyperlink_lines(width))
    }

    fn display_hyperlink_lines(&self, width: u16) -> Vec<HyperlinkLine> {
        let mut lines = vec![self.feed_title().into()];
        lines.extend(prefix_hyperlink_lines(
            self.body(width.saturating_sub(2)),
            "  ".into(),
            "  ".into(),
        ));
        lines
    }

    fn transcript_hyperlink_lines(&self, width: u16) -> Vec<HyperlinkLine> {
        self.display_hyperlink_lines(width)
    }

    fn raw_lines(&self) -> Vec<Line<'static>> {
        sanitize_user_text(self.text.as_str().into())
            .lines()
            .map(|line| Line::from(line.to_owned()))
            .collect()
    }
}
