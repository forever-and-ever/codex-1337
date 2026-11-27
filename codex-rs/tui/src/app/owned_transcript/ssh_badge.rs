use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::widgets::Widget;

use crate::AppServerTarget;
use crate::RemoteAppServerEndpoint;
use crate::style::accent_color;

pub(super) fn paint(target: &AppServerTarget, mut area: Rect, buf: &mut Buffer) -> Rect {
    let AppServerTarget::Remote {
        endpoint: RemoteAppServerEndpoint::Ssh { alias },
    } = target
    else {
        return area;
    };
    if area.is_empty() {
        return area;
    }

    area.height -= 1;
    let badge = Rect::new(area.x, area.bottom(), area.width, 1);
    Line::raw(format!("@{}", alias.as_str()))
        .fg(accent_color())
        .render(badge, buf);
    area
}
