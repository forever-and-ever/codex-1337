use std::io;

use codex_app_server_protocol::ClientInfo;
use codex_app_server_protocol::InitializeParams;
use tokio::process::Command;

use super::RemoteAppServerClient;
use super::SshConnectionFailure;
use super::ssh_connection_failure;

#[tokio::test]
async fn failed_ssh_proxy_startup_preserves_permanent_and_transient_failures() -> io::Result<()> {
    #[cfg(target_os = "linux")]
    const FAKE_SSH: &str = r#"
        read -r pid command state ppid pgrp sid tty rest < "/proc/$$/stat" || exit 1
        if [ "$pid" != "$pgrp" ] || [ "$pid" != "$sid" ] || [ "$tty" != 0 ]; then exit 1; fi
        printf '%s\n' "$1" >&2
        exit 255
    "#;
    #[cfg(not(target_os = "linux"))]
    const FAKE_SSH: &str = "printf '%s\n' \"$1\" >&2; exit 255";

    for (diagnostic, expected) in [
        (
            "Host key verification failed.",
            SshConnectionFailure::ActionRequired,
        ),
        (
            "ssh: connect to host home port 22: Connection refused",
            SshConnectionFailure::Retryable,
        ),
    ] {
        let mut fake_ssh = Command::new("/bin/sh");
        fake_ssh.args(["-c", FAKE_SSH, "ssh"]).arg(diagnostic);
        let result = RemoteAppServerClient::connect_ssh_with_command(
            1,
            "home".parse().map_err(io::Error::other)?,
            InitializeParams {
                client_info: ClientInfo {
                    name: "test".to_string(),
                    title: None,
                    version: "1".to_string(),
                },
                capabilities: None,
            },
            fake_ssh,
        )
        .await;
        let Err(error) = result else {
            return Err(io::Error::other(
                "fake ssh should close without a handshake",
            ));
        };
        assert_eq!(ssh_connection_failure(&error), Some(expected));
        assert!(error.to_string().contains(diagnostic));
    }
    Ok(())
}
