//! Actions operate on a frozen copy target, not a moving tail.
use super::Arc;
use super::EntryKey;
use super::HistoryCell;
use super::Line;
use super::Stylize;
use super::TranscriptView;
use super::ViewAction;
use super::copy_mode::CopyMode;
use super::footer::navigation_line;
use crate::bottom_pane::TranscriptFooter;
use crate::clipboard_copy::CopyFormat;
use crate::footer_hint::first_fitting_line;
use crate::history_cell::AgentMarkdownCell;
use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;

pub(super) const RESPONSE: &str = "Response";

impl TranscriptView {
    pub(crate) fn copy_target_cell(&self) -> Option<&Arc<dyn HistoryCell>> {
        self.copy_mode.as_ref()?;
        let selection = self.selection.as_ref()?;
        let cells = &selection.snapshot.cells;
        let key = selection.start.key;
        if let Some(cell) = cells.get(selection.start.index)
            && EntryKey::cell(cell) == key
        {
            return Some(cell);
        }
        cells.iter().find(|cell| EntryKey::cell(cell) == key)
    }

    pub(crate) fn set_copy_reference_preview(
        &mut self,
        preview: Option<Result<String, &'static str>>,
    ) {
        if let Some(mode) = &mut self.copy_mode {
            mode.reference_preview = preview;
        }
    }

    pub(super) fn annotatable_copy_reply(&self) -> Option<&AgentMarkdownCell> {
        self.copy_mode.as_ref()?;
        let selection = self.selection.as_ref()?;
        if selection.start.key != selection.end.key {
            return None;
        }
        self.copy_target_cell()?
            .as_any()
            .downcast_ref::<AgentMarkdownCell>()
            .filter(|reply| reply.interrupted_item.is_none())
    }

    pub(super) fn copy_shortcut(&self, key: KeyEvent) -> Option<ViewAction> {
        if key.kind != crossterm::event::KeyEventKind::Press {
            return None;
        }
        if crate::key_hint::plain(KeyCode::Char('r')).is_press(key) {
            return Some(ViewAction::CopyReference);
        }
        if crate::key_hint::plain(KeyCode::Char('a')).is_press(key) {
            return self
                .annotatable_copy_reply()
                .and_then(|reply| response_copy_source(reply))
                .map(ViewAction::AnnotateReply);
        }
        None
    }

    pub(super) fn copy_footer(&self, width: u16, mode: &CopyMode) -> TranscriptFooter {
        let mut lines = vec![Line::from(format!("Copy {}", mode.label.to_lowercase())).bold()];
        if let Some(preview) = &mode.reference_preview {
            match preview {
                Ok(reference) => lines.extend(
                    reference
                        .lines()
                        .map(|line| Line::from(line.to_owned()).dim()),
                ),
                Err(message) => lines.push(Line::from(*message).dim()),
            }
        }
        let controls = if self.annotatable_copy_reply().is_some() {
            [
                "↑/↓/j/k select · g/G ends · enter copy · r copy reference · a annotate · esc close",
                "↑/↓ select · enter copy · r copy reference · a annotate · esc",
                "enter copy · r copy reference · a annotate",
                "r copy reference · a annotate",
                "a annotate",
            ]
        } else {
            [
                "↑/↓/j/k select · g/G ends · enter copy · r copy reference · esc close",
                "↑/↓ select · enter copy · r copy reference · esc",
                "enter copy · r copy reference",
                "r copy reference",
                "enter copy",
            ]
        };
        lines.push(first_fitting_line(
            controls.into_iter().map(navigation_line),
            width,
        ));

        TranscriptFooter {
            text: lines.into(),
            cursor_column: None,
            is_interactive: true,
        }
    }
}

pub(super) fn block_payload(
    cell: &dyn HistoryCell,
    label: &str,
    source: Option<&str>,
) -> Option<(String, CopyFormat)> {
    if label == RESPONSE {
        response_copy_source(cell).map(|text| (text, CopyFormat::Markdown))
    } else {
        source.map(|text| (text.to_owned(), CopyFormat::PlainText))
    }
}

pub(super) fn response_copy_source(cell: &dyn HistoryCell) -> Option<String> {
    if !cell.as_any().is::<AgentMarkdownCell>() {
        return cell.copy_source().map(str::to_owned);
    }
    // Raw lines retain visible Markdown without hidden directives.
    let markdown = cell
        .raw_lines()
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    Some(crate::markdown_render::followup_labels(&markdown).into_owned())
}
