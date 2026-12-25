use crate::status::remote_connection::RemoteConnectionStatus;
use codex_install_context::Channel;
use codex_install_context::Distribution;

/// The current Codex CLI version as embedded at compile time.
pub const CODEX_CLI_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The owned distribution identity shown on Codex's user-facing surfaces.
pub const CODEX_DISPLAY_VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), "-1337");

pub(crate) fn status_line_version(connection: Option<&RemoteConnectionStatus>) -> String {
    let distribution = Distribution::running();
    let tui = match distribution.and_then(Distribution::tui_revision) {
        Some(revision) => format!("tui-{revision}"),
        None => "tui-dev".to_owned(),
    };
    let mut version = match connection {
        Some(server) => match server.build_revision {
            Some(revision) => format!("daemon-{revision}/{tui}"),
            None => format!("daemon-?/{tui}"),
        },
        None => tui,
    };
    if distribution.map(Distribution::channel) == Some(Channel::Staging) {
        version.push_str(" staging");
    }
    version
}

/// Upstream publishes release notes; the managed bundle updates independently on idle.
#[cfg(not(debug_assertions))]
pub(crate) fn release_notice(latest: String) -> Box<dyn crate::history_cell::HistoryCell> {
    if Distribution::running().is_some() {
        Box::new(crate::history_cell::SessionNoticeCell(
            crate::history_cell::new_info_event(
                format!("Upstream Codex {latest} released."),
                Some("https://github.com/openai/codex/releases/latest".to_string()),
            ),
        ))
    } else {
        Box::new(crate::history_cell::UpdateAvailableHistoryCell::new(
            latest,
            crate::update_action::get_update_action(),
        ))
    }
}
