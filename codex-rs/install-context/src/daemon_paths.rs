//! Runtime paths shared by the daemon and its clients.

use std::io;
use std::path::Path;
use std::path::PathBuf;

use codex_utils_absolute_path::AbsolutePathBuf;

use crate::Channel;

const APP_SERVER_CONTROL_SOCKET_DIR_NAME: &str = "app-server-control";
const APP_SERVER_CONTROL_SOCKET_FILE_NAME: &str = "app-server-control.sock";
const APP_SERVER_STARTUP_LOCK_FILE_NAME: &str = "app-server-startup.lock";
const DAEMON_RECOVERY_FILE_NAME: &str = "loaded-threads.json";

pub fn daemon_recovery_file_path(codex_home: &Path) -> PathBuf {
    Channel::current()
        .daemon_home(codex_home)
        .join("app-server-daemon")
        .join(DAEMON_RECOVERY_FILE_NAME)
}

pub fn app_server_control_socket_path(codex_home: &Path) -> io::Result<AbsolutePathBuf> {
    AbsolutePathBuf::from_absolute_path(
        Channel::current()
            .daemon_home(codex_home)
            .join(APP_SERVER_CONTROL_SOCKET_DIR_NAME)
            .join(APP_SERVER_CONTROL_SOCKET_FILE_NAME),
    )
}

pub fn app_server_startup_lock_path(codex_home: &Path) -> io::Result<AbsolutePathBuf> {
    AbsolutePathBuf::from_absolute_path(
        Channel::current()
            .daemon_home(codex_home)
            .join(APP_SERVER_CONTROL_SOCKET_DIR_NAME)
            .join(APP_SERVER_STARTUP_LOCK_FILE_NAME),
    )
}
