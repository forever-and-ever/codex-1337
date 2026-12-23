//! Markdown shared by task messages and coordination arrivals.

use super::sanitize_user_text;
use crate::markdown_render::ListSpacing;
use crate::terminal_hyperlinks::HyperlinkLine;

pub(super) fn render_message_body(source: &str, width: u16) -> Vec<HyperlinkLine> {
    let Some(wrap_width) = crate::width::usable_content_width_u16(width, 1) else {
        return Vec::new();
    };
    let source = sanitize_user_text(source.into());
    let mut lines = crate::markdown::render_markdown_agent_with_list_spacing(
        &source,
        Some(wrap_width),
        /*cwd*/ None,
        /*inline_visualization_context*/ None,
        ListSpacing::Uniform,
    );
    super::output_provenance::hang(&mut lines, crate::warpaint::Bracket::Message);
    for source in lines.iter_mut().filter_map(|line| line.source.as_mut()) {
        source.right_reserve = 1;
    }
    lines
}
