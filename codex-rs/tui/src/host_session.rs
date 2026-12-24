//! Reserve a row before layout so the badge cannot hide text or drift behind an overlay.
use crate::custom_terminal::Frame;
use ratatui::style::Color;
use ratatui::style::Modifier;
use ratatui::style::Style;

pub(super) fn present(frame: &mut Frame<'_>, render: impl FnOnce(&mut Frame<'_>)) {
    let area = frame.area();
    if area.is_empty() || !codex_install_context::host_session::active() {
        render(frame);
        return;
    }
    frame.viewport_area.height -= 1;
    render(frame);
    let row = area.bottom() - 1;
    let style = Style::default()
        .bg(Color::Yellow)
        .fg(Color::Black)
        .add_modifier(Modifier::BOLD);
    frame
        .buffer_mut()
        .set_stringn(area.left(), row, " HOST ", usize::from(area.width), style);
}
