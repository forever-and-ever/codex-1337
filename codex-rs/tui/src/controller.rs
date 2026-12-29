//! Local effects that cross from the remote protocol into the operator's terminal.
pub(crate) use codex_app_server_client::land::active;

pub(crate) fn open_browser(url: &str) -> std::io::Result<()> {
    if active() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "copy the address to open it outside the controller",
        ));
    }
    webbrowser::open(url)
}

pub(crate) fn environment_label() -> &'static str {
    if active() {
        "Land environment: "
    } else {
        "Environment: "
    }
}

/// Approval modals replace the composer, including its destination badge.
/// Keep the trusted badge below the request even when the body scrolls.
pub(crate) fn operator_prompt<'a>(
    panel: crate::render::renderable::RenderableItem<'a>,
    badge: Option<&'a str>,
) -> crate::render::renderable::RenderableItem<'a> {
    use crate::render::renderable::FlexRenderable;
    use crate::render::renderable::RenderableItem;
    use ratatui::style::Stylize;

    let mut stack = FlexRenderable::new();
    stack.push(/*flex*/ 1, panel);
    let badge = ratatui::text::Line::raw(badge.unwrap_or("No destination"))
        .fg(crate::style::accent_color());
    stack.push(/*flex*/ 0, RenderableItem::Owned(Box::new(badge)));
    RenderableItem::Owned(Box::new(stack))
}

/// The renderer supplies its own framing. A backend cannot supply terminal
/// controls, including through a cell which resembles one of our OSC links.
pub(crate) fn visible(symbol: &str) -> &str {
    if symbol.chars().any(|ch| {
        ch.is_control() || matches!(ch, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    }) {
        "�"
    } else {
        symbol
    }
}
