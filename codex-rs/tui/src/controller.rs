//! Local effects that cross from the remote protocol into the operator's terminal.
pub(crate) mod access;
pub(crate) mod provision;
pub(crate) use codex_app_server_client::land::active;

/// The controller owns no provider authority. Host enforces its own ceiling.
pub(crate) fn auxiliary_threads() -> bool {
    !active()
        && codex_http_client::disclosure::allows(
            codex_http_client::disclosure::Channel::AuxiliaryThread,
        )
}

pub(crate) fn open_browser(url: &str) -> std::io::Result<()> {
    if active() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "copy the address to open it outside the controller",
        ));
    }
    webbrowser::open(url)
}

/// Only mouse/keyboard link activation gets a desktop handoff. Login,
/// plugin and server events still use the non-exporting browser path.
pub(crate) fn follow_link(url: &str, installation: Option<&str>) -> std::io::Result<()> {
    if !active() {
        return open_browser(url);
    }
    #[cfg(target_os = "linux")]
    {
        let mut socket = std::os::unix::net::UnixStream::connect("/operator/open")?;
        let deadline = std::time::Duration::from_secs(/*secs*/ 2);
        socket.set_read_timeout(Some(deadline))?;
        socket.set_write_timeout(Some(deadline))?;
        serde_json::to_writer(&mut socket, &(installation, url))?;
        socket.shutdown(std::net::Shutdown::Write)?;
        let mut ack = [0];
        std::io::Read::read_exact(&mut socket, &mut ack)?;
        if ack == [1] {
            return Ok(());
        }
    }
    Err(std::io::Error::other(
        "Cannot open this link on the desktop",
    ))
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
