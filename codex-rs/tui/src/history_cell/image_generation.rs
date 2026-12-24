//! Image history preserves the last known status without inventing completion or liveness.

use super::PlainHistoryCell;
use codex_utils_absolute_path::AbsolutePathBuf;
use ratatui::style::Stylize;
use ratatui::text::Line;
use url::Url;

pub(super) fn new_image_generation_call(
    call_id: String,
    status: &str,
    revised_prompt: Option<String>,
    saved_path: Option<AbsolutePathBuf>,
) -> PlainHistoryCell {
    let detail = revised_prompt.unwrap_or(call_id);
    let heading = match status {
        "completed" => vec!["• ".dim(), "Generated Image:".bold()].into(),
        "failed" => vec!["✗ ".red().bold(), "Image generation failed".bold()].into(),
        status => {
            let status = if status.is_empty() {
                "status unavailable"
            } else {
                status
            };
            vec!["• ".dim(), format!("Image generation · {status}").bold()].into()
        }
    };
    let mut lines: Vec<Line<'static>> = vec![heading, vec!["  └ ".dim(), detail.dim()].into()];
    if let Some(saved_path) = saved_path {
        let saved_path = Url::from_file_path(saved_path.as_path())
            .map_or_else(|()| saved_path.display().to_string(), |url| url.to_string());
        lines.push(vec!["  └ ".dim(), "Saved to: ".dim(), saved_path.into()].into());
    }

    PlainHistoryCell::new(lines)
}

// The result is already shared by the wire item. Keep that immutable revision,
// not a fresh read of a generated file that may have been replaced since.
pub(crate) struct GeneratedImageCell {
    caption: PlainHistoryCell,
    result: Option<std::sync::Arc<str>>,
}

impl GeneratedImageCell {
    pub(crate) fn from_item(
        item: codex_app_server_protocol::ImageGenerationItem,
        timestamp: Option<super::HistoryTimestamp>,
    ) -> Self {
        let result = match item.image {
            codex_app_server_protocol::GeneratedImageRef::Inline { result }
                if item.status == "completed" && !result.is_empty() =>
            {
                Some(result)
            }
            _ => None,
        };
        let mut caption = super::new_image_generation_call(
            item.id,
            &item.status,
            item.revised_prompt,
            item.saved_path,
        );
        caption.timestamp = timestamp;
        Self { caption, result }
    }

    pub(super) fn heading(&self) -> Option<Line<'static>> {
        self.caption.lines.first().cloned()
    }

    pub(crate) fn preview(&self, thumbnails: &mut crate::inline_graphics::Thumbnails) {
        if let Some(encoded) = &self.result {
            if encoded.starts_with("data:") {
                thumbnails.data_url(encoded);
            } else {
                thumbnails.base64(encoded);
            }
        }
    }
}

impl std::fmt::Debug for GeneratedImageCell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.caption.fmt(f)
    }
}

impl super::HistoryCell for GeneratedImageCell {
    fn transcript_timestamp(&self) -> Option<super::HistoryTimestamp> {
        self.caption.timestamp
    }

    fn display_lines(&self, width: u16) -> Vec<Line<'static>> {
        self.caption.display_lines(width)
    }

    fn raw_lines(&self) -> Vec<Line<'static>> {
        self.caption.raw_lines()
    }

    fn nested_summary_lines(&self, width: u16) -> Vec<super::HyperlinkLine> {
        self.caption.nested_summary_lines(width)
    }

    fn nested_detail_lines(&self, width: u16) -> Vec<super::HyperlinkLine> {
        // Nested execution shows the operation. Only the script's published
        // output belongs in its result, not the generator's private receipt.
        let mut lines = self.caption.nested_summary_lines(width);
        super::output_provenance::mark_lines(
            &mut lines,
            super::output_provenance::OutputProvenance::Client,
        );
        lines
    }

    fn has_nested_details(&self, width: u16) -> bool {
        self.caption.has_nested_details(width)
    }
}
