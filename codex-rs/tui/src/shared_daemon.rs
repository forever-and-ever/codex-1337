//! The production distribution connects to the service. It never prepares a standalone
//! daemon: that path can discard the service's recovery file during an idle replacement.

use std::io;
use std::path::Path;

use codex_install_context::Channel;
use codex_install_context::Distribution;

use super::AbsolutePathBuf;
use super::find_default_daemon_socket;

pub(super) fn allow_embedded() -> bool {
    codex_install_context::host_session::active()
        || std::env::var_os("CODEX_ALLOW_EMBEDDED_SERVER").is_some()
}

pub(super) fn service_owned() -> bool {
    cfg!(target_os = "linux")
        && Distribution::running().is_some_and(|bundle| bundle.channel() == Channel::Production)
}

pub(super) async fn discover(codex_home: &Path) -> io::Result<Option<AbsolutePathBuf>> {
    let socket = find_default_daemon_socket(codex_home).await;
    if !service_owned() {
        return socket;
    }
    match socket {
        Ok(Some(socket)) => Ok(Some(socket)),
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => {
            let path = codex_app_server_client::app_server_control_socket_path(codex_home)?;
            Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!(
                    "Shared Codex server socket is missing: {}. Retry after restart or check codex-app-server.service.",
                    path.display()
                ),
            ))
        }
    }
}
