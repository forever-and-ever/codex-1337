//! Reserve a row before layout so the badge cannot hide text or drift behind an overlay.
use crate::custom_terminal::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::style::Modifier;
use ratatui::style::Style;

const BADGE: &str = " HOST ";
pub(crate) fn status_start(badge: Option<&str>) -> u16 {
    u16::try_from(badge.unwrap_or(BADGE).len() + 1).unwrap_or(u16::MAX)
}

pub(crate) fn reserve(area: Rect, start: u16) -> Rect {
    if start == 0 {
        return area;
    }
    if start >= area.width {
        return Rect::default();
    }
    // The status body already supplies its own inset.
    let indent = crate::bottom_pane::inset_footer_hint_area(area).x - area.x;
    let shift = start.saturating_sub(indent);
    Rect::new(area.x + shift, area.y, area.width - shift, area.height)
}

pub(super) fn present(frame: &mut Frame<'_>, render: impl FnOnce(&mut Frame<'_>)) {
    let area = frame.area();
    if area.is_empty() || !codex_install_context::host_session::active() {
        render(frame);
        return;
    }
    frame.viewport_area.height -= 1;
    render(frame);
    let badge = frame.host_badge.take();
    paint(area, frame.buffer_mut(), badge.as_deref());
}

pub(crate) fn paint(area: Rect, buffer: &mut Buffer, badge: Option<&str>) {
    let row = area.bottom() - 1;
    let style = Style::default()
        .bg(Color::Yellow)
        .fg(Color::Black)
        .add_modifier(Modifier::BOLD);
    buffer.set_stringn(
        area.left(),
        row,
        badge.unwrap_or(BADGE),
        usize::from(area.width),
        style,
    );
}
